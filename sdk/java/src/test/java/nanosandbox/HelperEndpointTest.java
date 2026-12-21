package nanosandbox;

import static org.junit.jupiter.api.Assertions.assertEquals;
import static org.junit.jupiter.api.Assertions.assertNotNull;
import static org.junit.jupiter.api.Assertions.assertTrue;

import java.util.List;
import org.junit.jupiter.api.Assumptions;
import org.junit.jupiter.api.Test;

/**
 * Handshake against a real helper endpoint (any OS; on Windows a named pipe,
 * with the pinned PowerShell identity check). Opt-in: set
 * {@code NANOSB_HELPER_SOCKET} to the endpoint of a running helper, e.g.
 *
 * <pre>
 * nanosb-runtime serve --socket C:\Temp\nb\helper.sock
 * set NANOSB_HELPER_SOCKET=C:\Temp\nb\helper.sock
 * mvn -q -B -f sdk/java/pom.xml test -Dtest=HelperEndpointTest
 * </pre>
 *
 * <p>Only {@code hello} and {@code list} are exercised (no VM needed). The
 * negotiated protocol must be {@code 1.1.0} unless
 * {@code NANOSB_HELPER_PROTOCOL} says otherwise (the conformance harness
 * answers {@code 1.0.0}). Prints the first-connect (identity check) and
 * second-connect (cached) latencies.
 */
class HelperEndpointTest {

    @Test
    void helloAndListAgainstARunningHelper() throws Exception {
        String endpoint = System.getenv("NANOSB_HELPER_SOCKET");
        Assumptions.assumeTrue(endpoint != null && !endpoint.isEmpty(),
                "set NANOSB_HELPER_SOCKET to a running helper endpoint");
        String want = System.getenv().getOrDefault("NANOSB_HELPER_PROTOCOL", "1.1.0");

        long t0 = System.nanoTime();
        try (Connection conn = new Connection(endpoint)) {
            conn.open();
            long first = System.nanoTime() - t0;
            assertEquals("hello_ok", conn.hello().getStr("type"));
            assertTrue(Connection.SUPPORTED_PROTOCOLS.contains(conn.protocol()), conn.protocol());
            assertEquals(want, conn.protocol());
            assertTrue(conn.capabilities().contains("lifecycle"), conn.capabilities().toString());

            long t1 = System.nanoTime();
            SandboxClient client = SandboxClient.connect(endpoint);
            long second = System.nanoTime() - t1;
            assertEquals(want, client.protocolVersion());
            assertTrue(client.supports("lifecycle"));
            List<Json> boxes = client.list(false);
            assertNotNull(boxes);
            System.out.printf("helper %s at %s: protocol %s, first connect %.1f ms, second connect %.1f ms,"
                            + " %d sandbox(es)%n",
                    client.helperVersion(), endpoint, client.protocolVersion(),
                    first / 1e6, second / 1e6, boxes.size());
        }
    }
}
