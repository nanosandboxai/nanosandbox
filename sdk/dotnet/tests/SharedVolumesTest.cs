using System;
using System.Collections.Generic;

/// <summary>Volumes of the host and shared volumes: the exact requests of the client and the builders.</summary>
[TestClass]
public class SharedVolumesTest {
    private const String Volume = "{\"type\":\"volume\",\"name\":\"home\",\"used_bytes\":0,\"managed\":true}";
    private const String Ok = "{\"type\":\"ok\",\"version\":\"1\"}";

    /// Runs `call` against a helper that answers `response`; returns the request it got.
    private static String RequestOf(String response, Action<SandboxClient> call) {
        using (FakeHelper h = new FakeHelper()) {
            h.pushScript(response);
            call(SandboxClient.connect(h.Path()));
            return h.requests()[0];
        }
    }

    [TestMethod]
    public void Test_Create_sends_a_managed_volume() {
        String sent = RequestOf(Volume, c => {
            JsonValue created = c.volumeCreate(VolumeBuilder.shared("home", 1L << 30).build());
            Assert.AreEqual("home", created.str("name"));
            Assert.IsTrue(created.boolVal("managed"));
        });
        Assert.AreEqual(
            "{\"type\":\"volume_create\",\"volume\":{\"name\":\"home\",\"quota_bytes\":1073741824,\"managed\":true}}",
            sent);
    }

    [TestMethod]
    public void Test_Folder_volume_is_not_managed() {
        Assert.AreEqual(
            "{\"name\":\"data\",\"dir\":\"/host/data\"}",
            new VolumeBuilder("data").withDir("/host/data").build().stringify());
    }

    [TestMethod]
    public void Test_Sandbox_attaches_volumes_by_name() {
        String sent = RequestOf(Ok, c => c.createWith(new SandboxBuilder("alpine:latest").withName("box")
            .withVolume("home", "/home/developer")
            .withVolume("data", "/data", true)));
        Assert.AreEqual(
            "{\"type\":\"create\",\"spec\":{\"image\":\"alpine:latest\",\"name\":\"box\",\"mounts\":["
                + "{\"volume\":\"home\",\"guest_path\":\"/home/developer\",\"readonly\":false},"
                + "{\"volume\":\"data\",\"guest_path\":\"/data\",\"readonly\":true}]}}",
            sent);
    }

    [TestMethod]
    public void Test_List_get_and_remove_send_no_sandbox_name() {
        Assert.AreEqual("{\"type\":\"volume_list\"}", RequestOf(
            "{\"type\":\"volumes\",\"volumes\":[" + Volume + "]}",
            c => Assert.AreEqual("home", c.volumeList()[0].str("name"))));
        Assert.AreEqual("{\"type\":\"volume_get\",\"volume\":\"home\"}", RequestOf(
            Volume, c => Assert.AreEqual("home", c.volumeGet("home").str("name"))));
        Assert.AreEqual("{\"type\":\"volume_remove\",\"volume\":\"home\"}", RequestOf(
            Ok, c => c.volumeRemove("home")));
    }

    [TestMethod]
    public void Test_Checkpoint_and_list_of_versions() {
        String v1 = "{\"id\":\"v1\",\"volume\":\"home\",\"created_at_ms\":1000,\"reason\":\"stop\",\"disk_bytes\":64}";
        String v2 = "{\"type\":\"volume_checkpoint\",\"id\":\"v2\",\"volume\":\"home\",\"created_at_ms\":2000,"
            + "\"reason\":\"manual\",\"disk_bytes\":64}";
        Assert.AreEqual("{\"type\":\"volume_checkpoint\",\"volume\":\"home\"}", RequestOf(
            v2, c => Assert.AreEqual("v2", c.volumeCheckpoint("home").str("id"))));
        Assert.AreEqual("{\"type\":\"volume_checkpoints\",\"volume\":\"home\"}", RequestOf(
            "{\"type\":\"volume_checkpoints\",\"checkpoints\":[" + v2 + "," + v1 + "]}",
            c => {
                List<JsonValue> versions = c.volumeCheckpoints("home");
                Assert.AreEqual(2, versions.Count);
                Assert.AreEqual("v2", versions[0].str("id"));
                Assert.AreEqual("v1", versions[1].str("id"));
            }));
    }

    [TestMethod]
    public void Test_Restore_and_copy() {
        Assert.AreEqual("{\"type\":\"volume_restore\",\"volume\":\"home\",\"checkpoint\":\"v1\"}", RequestOf(
            Volume, c => Assert.AreEqual("home", c.volumeRestore("home", "v1").str("name"))));
        Assert.AreEqual("{\"type\":\"volume_copy\",\"volume\":\"home\",\"new_name\":\"home 2\"}", RequestOf(
            Volume.Replace("\"home\"", "\"home 2\""),
            c => Assert.AreEqual("home 2", c.volumeCopy("home", "home 2").str("name"))));
    }

    [TestMethod]
    public void Test_Restore_of_a_volume_in_use_is_invalid_state() {
        RequestOf("{\"type\":\"error\",\"code\":\"invalid_state\",\"message\":\"volume 'home' is in use\"}", c => {
            var e = Assert.ThrowsException<NanosbError>(() => c.volumeRestore("home", "v1"));
            Assert.AreEqual("invalid_state", e.errorCode);
        });
    }
}
