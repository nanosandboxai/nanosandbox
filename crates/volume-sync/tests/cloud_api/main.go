// Command synctest serves the API of nanosandboxai/cloud for the tests of volume sync
// (../cloud_live.rs). The test builds it inside a checkout of that repository, with
// `go build -overlay`, so nothing is written there.
//
// The router, the handlers, the database with its migrations, and the client of the
// storage are the API's own. Two things that only Azure has are replaced, as in the
// API's own tests: the token for the storage (Azurite does not check its signature) and
// the Key Vault that wraps the key of a volume.
package main

import (
	"bytes"
	"context"
	"crypto/tls"
	"encoding/base64"
	"encoding/hex"
	"encoding/json"
	"errors"
	"fmt"
	"log/slog"
	"net"
	"net/http"
	"net/http/httputil"
	"os"
	"strconv"
	"strings"
	"sync/atomic"
	"time"

	"github.com/Azure/azure-sdk-for-go/sdk/azcore"
	"github.com/Azure/azure-sdk-for-go/sdk/azcore/policy"
	"github.com/Azure/azure-sdk-for-go/sdk/storage/azblob/container"
	"github.com/google/uuid"
	"github.com/jackc/pgx/v5/pgxpool"

	"github.com/nanosandboxai/cloud/internal/auth"
	"github.com/nanosandboxai/cloud/internal/azure"
	"github.com/nanosandboxai/cloud/internal/config"
	"github.com/nanosandboxai/cloud/internal/health"
	apihttp "github.com/nanosandboxai/cloud/internal/http"
	"github.com/nanosandboxai/cloud/internal/metrics"
	"github.com/nanosandboxai/cloud/internal/redact"
	"github.com/nanosandboxai/cloud/internal/store"
	"github.com/nanosandboxai/cloud/internal/vault"
	"github.com/nanosandboxai/cloud/internal/volumefmt"
	"github.com/nanosandboxai/cloud/internal/volumes"
)

type azuriteToken struct{}

func (azuriteToken) GetToken(context.Context, policy.TokenRequestOptions) (azcore.AccessToken, error) {
	now := time.Now()
	part := func(s string) string { return base64.RawURLEncoding.EncodeToString([]byte(s)) }
	claims := fmt.Sprintf(`{"aud":"https://storage.azure.com","iss":"https://sts.windows.net/ab1f708d-50f6-404c-a006-d71b2ac7a606/","iat":%d,"nbf":%d,"exp":%d,"oid":"23657296-5cd5-45b0-a809-d972a7f4dfe1","tid":"ab1f708d-50f6-404c-a006-d71b2ac7a606"}`,
		now.Unix()-60, now.Unix()-60, now.Add(time.Hour).Unix())
	return azcore.AccessToken{Token: part(`{"alg":"RS256","typ":"JWT"}`) + "." + part(claims) + "." + part("x"), ExpiresOn: now.Add(time.Hour)}, nil
}

type keys struct{}

func (keys) Wrap(_ context.Context, tenantID string, secret []byte) (vault.Wrapped, error) {
	return vault.Wrapped{Version: "v1", Data: append([]byte(tenantID), secret...)}, nil
}

func (keys) Unwrap(_ context.Context, tenantID string, w vault.Wrapped) ([]byte, error) {
	secret, ok := bytes.CutPrefix(w.Data, []byte(tenantID))
	if !ok {
		return nil, errors.New("wrapped with another key")
	}
	return secret, nil
}

// storage is the API's own, but the next blocks can be looked past, as if they had not
// arrived, and the next accesses can have ended already.
type storage struct {
	*azure.VolumeStorage
	lose, ended atomic.Int64
}

func (s *storage) Size(ctx context.Context, container, name string) (int64, error) {
	if s.lose.Add(-1) >= 0 {
		return 0, azure.ErrNoBlob
	}
	return s.VolumeStorage.Size(ctx, container, name)
}

func (s *storage) Access(ctx context.Context, container string, write bool, from azure.AddressRange, life time.Duration) (redact.Secret, time.Time, error) {
	if s.ended.Add(-1) >= 0 {
		life = -time.Second
	}
	return s.VolumeStorage.Access(ctx, container, write, from, life)
}

// proxy stands between the devices and Azurite. It can make each request take longer, as
// a network does, and counts the blocks that arrive.
type proxy struct {
	url     string
	delay   atomic.Int64
	uploads atomic.Int64
}

func newProxy() (*proxy, error) {
	certificate, err := tls.LoadX509KeyPair(os.Getenv("CERTIFICATES")+"/cert.pem", os.Getenv("CERTIFICATES")+"/key.pem")
	if err != nil {
		return nil, err
	}
	listener, err := tls.Listen("tcp", "127.0.0.1:0", &tls.Config{Certificates: []tls.Certificate{certificate}})
	if err != nil {
		return nil, err
	}
	_, port, _ := net.SplitHostPort(listener.Addr().String())
	p := &proxy{url: "https://" + os.Getenv("STORAGE_HOST") + ":" + port}
	azurite := &httputil.ReverseProxy{
		Rewrite: func(r *httputil.ProxyRequest) { r.Out.URL.Scheme, r.Out.URL.Host = "https", r.In.Host },
		Transport: &http.Transport{MaxIdleConnsPerHost: 64, TLSClientConfig: &tls.Config{InsecureSkipVerify: true},
			DialContext: func(ctx context.Context, network, _ string) (net.Conn, error) {
				return new(net.Dialer).DialContext(ctx, network, os.Getenv("AZURITE_ADDRESS"))
			}},
		ModifyResponse: func(r *http.Response) error {
			if r.Request.Method == http.MethodPut && r.StatusCode == http.StatusCreated && strings.Contains(r.Request.URL.Path, "/blocks/") {
				p.uploads.Add(1)
			}
			return nil
		},
	}
	go func() {
		_ = http.Serve(listener, http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
			time.Sleep(time.Duration(p.delay.Load()))
			azurite.ServeHTTP(w, r)
		}))
	}()
	return p, nil
}

// searched is what search saw.
type searched struct {
	Blocks int `json:"blocks"`
	Found  int `json:"found"`
}

// search opens every block that is stored for a volume, also those that no list names, and
// counts the ones that hold a text.
func search(ctx context.Context, pool *pgxpool.Pool, blobs *azure.VolumeStorage, client *http.Client, volume, text string) (searched, error) {
	var (
		out         searched
		set, tenant string
	)
	if err := pool.QueryRow(ctx, `SELECT set_id, tenant_id FROM volumes WHERE id=$1`, volume).Scan(&set, &tenant); err != nil {
		return out, err
	}
	place, err := store.NewVolumeAccessStore(pool).Storage(ctx, set)
	if err != nil {
		return out, err
	}
	raw, err := keys{}.Unwrap(ctx, tenant, vault.Wrapped{Data: place.WrappedKey})
	if err != nil {
		return out, err
	}
	key, err := volumefmt.ParseVolumeKey(raw)
	if err != nil {
		return out, err
	}
	opened, err := volumefmt.DeriveKeys(key, uuid.MustParse(set))
	if err != nil {
		return out, err
	}
	box, err := container.NewClient(blobs.ContainerURL(place.Container), azuriteToken{}, &container.ClientOptions{ClientOptions: azcore.ClientOptions{Transport: client}})
	if err != nil {
		return out, err
	}
	for pages := box.NewListBlobsFlatPager(&container.ListBlobsFlatOptions{Prefix: new("blocks/")}); pages.More(); {
		page, err := pages.NextPage(ctx)
		if err != nil {
			return out, err
		}
		for _, blob := range page.Segment.BlobItems {
			name, err := hex.DecodeString((*blob.Name)[strings.LastIndex(*blob.Name, "/")+1:])
			if err != nil {
				return out, err
			}
			object, err := blobs.Read(ctx, place.Container, *blob.Name, volumefmt.MaxBlockObject)
			if err != nil {
				return out, err
			}
			block, err := opened.OpenBlock(volumefmt.BlockID(name), object)
			if err != nil {
				return out, err
			}
			out.Blocks++
			if bytes.Contains(block, []byte(text)) {
				out.Found++
			}
		}
	}
	return out, nil
}

func main() {
	if err := run(); err != nil {
		fmt.Fprintln(os.Stderr, err)
		os.Exit(1)
	}
}

func run() error {
	ctx := context.Background()
	log := slog.New(slog.NewTextHandler(os.Stderr, nil))
	pool, err := store.NewPool(ctx, os.Getenv("DATABASE_URL"), 8)
	if err != nil {
		return err
	}
	if err := store.Migrate(ctx, pool, "migrations"); err != nil {
		return err
	}
	proxy, err := newProxy()
	if err != nil {
		return err
	}
	client := &http.Client{Timeout: 20 * time.Second, Transport: &http.Transport{
		MaxIdleConnsPerHost: volumes.ChecksAtOnce,
		TLSClientConfig:     &tls.Config{InsecureSkipVerify: true}, // its certificate is made for the test
		DialContext: func(ctx context.Context, network, _ string) (net.Conn, error) {
			return new(net.Dialer).DialContext(ctx, network, os.Getenv("AZURITE_ADDRESS"))
		},
	}}
	blobs, err := azure.NewVolumeStorage(proxy.url, azuriteToken{}, client)
	if err != nil {
		return err
	}
	stored := &storage{VolumeStorage: blobs}
	listener, err := net.Listen("tcp", "127.0.0.1:0")
	if err != nil {
		return err
	}
	url := "http://" + listener.Addr().String()
	users := store.NewUserStore(pool, nil, "usd")
	sessions := &auth.Sessions{Users: users, PublicURL: url, Lifetime: time.Hour, Log: log}
	all := store.NewVolumeStore(pool)
	deps := &apihttp.Deps{
		Tenants: store.NewTenantStore(pool), Tokens: store.NewTokenStore(pool), Identities: store.NewIdentityStore(pool),
		Access: store.NewAccessStore(pool), Volumes: all, Devices: store.NewDeviceStore(pool), PublicURL: url,
		VolumeLimits: &config.Volumes{DefaultDiskGiB: 16, MaxDiskGiB: 64, DeviceCredentialLifetime: time.Hour},
		VolumeData:   &volumes.Service{Rights: store.NewVolumeAccessStore(pool), Volumes: all, Storage: stored, Keys: keys{}, Life: 15 * time.Minute},
		Audit:        store.NewAuditStore(pool), Idempotency: store.NewIdempotencyStore(pool),
		RateLimiter: store.NewRateLimiter(pool, 1000, 1000), Sessions: sessions, Log: log,
	}
	api := apihttp.NewRouter(log, &health.Health{Pool: pool, Log: log}, metrics.New(), deps)
	mux := http.NewServeMux()
	mux.Handle("/", api)
	// What the test controls.
	mux.HandleFunc("POST /test/sign-in", func(w http.ResponseWriter, r *http.Request) {
		token, hash, err := auth.GenerateSessionToken()
		if err == nil {
			name := r.FormValue("name")
			_, err = users.SignIn(r.Context(), store.Identity{Provider: "github", Subject: name, Name: name}, store.NewSession{TokenHash: hash, Lifetime: time.Hour})
		}
		if err != nil {
			http.Error(w, err.Error(), http.StatusInternalServerError)
			return
		}
		_ = json.NewEncoder(w).Encode(auth.SessionCookie + "=" + token)
	})
	mux.HandleFunc("POST /test/lose-blocks", func(http.ResponseWriter, *http.Request) { stored.lose.Store(2) })
	mux.HandleFunc("POST /test/end-access", func(http.ResponseWriter, *http.Request) { stored.ended.Store(1) })
	mux.HandleFunc("POST /test/delay", func(_ http.ResponseWriter, r *http.Request) {
		ms, _ := strconv.Atoi(r.FormValue("ms"))
		proxy.delay.Store(int64(time.Duration(ms) * time.Millisecond))
	})
	// How many blocks the devices have uploaded since the last question.
	mux.HandleFunc("POST /test/uploads", func(w http.ResponseWriter, _ *http.Request) {
		_ = json.NewEncoder(w).Encode(proxy.uploads.Swap(0))
	})
	mux.HandleFunc("POST /test/search", func(w http.ResponseWriter, r *http.Request) {
		found, err := search(r.Context(), pool, blobs, client, r.FormValue("volume"), r.FormValue("text"))
		if err != nil {
			http.Error(w, err.Error(), http.StatusInternalServerError)
			return
		}
		_ = json.NewEncoder(w).Encode(found)
	})
	fmt.Println(url)
	return http.Serve(listener, mux)
}
