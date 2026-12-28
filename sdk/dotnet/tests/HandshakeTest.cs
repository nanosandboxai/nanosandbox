using System;
using System.Collections.Generic;

/// <summary>The hello handshake: the client offers 1.0.0..1.1.0 and accepts either answer.</summary>
[TestClass]
public class HandshakeTest {
    private static String HelloOk(String protocol) {
        return "{\"type\":\"hello_ok\",\"protocol\":\"" + protocol + "\",\"capabilities\":[\"lifecycle\",\"docker\"]}";
    }

    [TestMethod]
    public void Test_Hello_offers_1_0_0_to_1_1_0() {
        using (FakeHelper h = new FakeHelper(HelloOk("1.1.0"))) {
            SandboxClient.connect(h.Path());
            String hello = h.hellos()[0];
            StringAssert.Contains(hello, "\"type\":\"hello\"");
            StringAssert.Contains(hello, "\"protocol_min\":\"1.0.0\"");
            StringAssert.Contains(hello, "\"protocol_max\":\"1.1.0\"");
            StringAssert.Contains(hello, "\"accept_unknown_capabilities\":true");
        }
    }

    [TestMethod]
    public void Test_Hello_accepts_1_1_0_and_1_0_0() {
        foreach (String v in new[] { "1.1.0", "1.0.0" }) {
            using (FakeHelper h = new FakeHelper(HelloOk(v))) {
                Conn conn = new Conn(h.Path());
                try {
                    Assert.AreEqual(v, conn.protocol());
                } finally {
                    conn.close();
                }
                SandboxClient client = SandboxClient.connect(h.Path());
                Assert.IsTrue(client.supports("lifecycle"));
            }
        }
    }

    [TestMethod]
    public void Test_Hello_rejects_other_versions() {
        foreach (String v in new[] { "2.0.0", "1.2.0", "0.9.0", "" }) {
            using (FakeHelper h = new FakeHelper(HelloOk(v))) {
                var e = Assert.ThrowsException<NanosbError>(() => SandboxClient.connect(h.Path()));
                Assert.AreEqual("incompatible_version", e.errorCode, "protocol " + v);
            }
        }
    }

    [TestMethod]
    public void Test_Hello_error_frame_is_raised() {
        using (FakeHelper h = new FakeHelper("{\"type\":\"error\",\"code\":\"incompatible_version\",\"message\":\"no overlap\"}")) {
            var e = Assert.ThrowsException<NanosbError>(() => SandboxClient.connect(h.Path()));
            Assert.AreEqual("incompatible_version", e.errorCode);
        }
    }

    [TestMethod]
    public void Test_Hello_tolerates_an_unknown_capability() {
        using (FakeHelper h = new FakeHelper(
            "{\"type\":\"hello_ok\",\"protocol\":\"1.1.0\",\"capabilities\":[\"shared_volumes\",\"some_future_cap\"]}")) {
            SandboxClient client = SandboxClient.connect(h.Path());
            Assert.IsTrue(client.supports("shared_volumes"));
            Assert.IsTrue(client.supports("some_future_cap"));
        }
    }

    [TestMethod]
    public void Test_Supported_protocols() {
        Assert.IsTrue(Conn.isSupportedProtocol("1.0.0"));
        Assert.IsTrue(Conn.isSupportedProtocol("1.1.0"));
        Assert.IsFalse(Conn.isSupportedProtocol("1.1.1"));
        Assert.IsFalse(Conn.isSupportedProtocol("2.0.0"));
    }
}

/// <summary>
/// Against a real helper endpoint (CI on Windows points NANOSB_HELPER_SOCKET at
/// a running nanosb-runtime or nanosb-conformance). Skipped when unset.
/// </summary>
[TestClass]
public class LiveHelperTest {
    [TestMethod]
    public void Test_Live_helper_hello_and_list() {
        String? sock = Environment.GetEnvironmentVariable("NANOSB_HELPER_SOCKET");
        if (String.IsNullOrEmpty(sock)) {
            Assert.Inconclusive("set NANOSB_HELPER_SOCKET to test against a running helper");
        }
        String want = Environment.GetEnvironmentVariable("NANOSB_HELPER_PROTOCOL") ?? "1.1.0";
        Conn conn = new Conn(sock);
        try {
            String got = conn.protocol();
            CollectionAssert.Contains(new[] { "1.0.0", "1.1.0" }, got);
            Assert.AreEqual(want, got);
        } finally {
            conn.close();
        }
        SandboxClient client = SandboxClient.connect(sock);
        Assert.IsTrue(client.supports("lifecycle"), "helper must advertise lifecycle");
        List<JsonValue> boxes = client.list(false);
        Assert.IsNotNull(boxes);
    }
}
