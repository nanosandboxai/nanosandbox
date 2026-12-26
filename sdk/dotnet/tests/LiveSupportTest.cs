/// <summary>Unit tests of Live.cs, the support of the live tests: no helper, no sandbox.</summary>
[TestClass]
public class LiveSupportTest {
    private static Action Fail(string message) => () => throw new Exception(message);

    private static string Failure(Action work, Action clean) =>
        Assert.ThrowsException<Exception>(() => Live.ThenCleanUp(work, clean)).Message;

    [TestMethod]
    public void A_failure_and_a_failed_clean_up_are_both_reported() {
        Assert.AreEqual("the real one\n--- the clean-up failed: the other",
            Failure(Fail("the real one"), Fail("the other")));
        var cleaned = false;
        Assert.AreEqual("the real one", Failure(Fail("the real one"), () => cleaned = true));
        Assert.IsTrue(cleaned);
        Assert.AreEqual("the clean-up failed: the other", Failure(() => { }, Fail("the other")));
    }

    [TestMethod]
    public void Only_the_exact_run_id_is_ours() {
        var names = new[] { "go1", "go1-a", "go1x", "go10-a", "ago1", "go" };
        CollectionAssert.AreEqual(new[] { "go1", "go1-a" }, names.Where(n => Live.OfRun(n, "go1")).ToArray());
    }

    [TestMethod]
    public void A_corpus_that_checks_nothing_is_refused() {
        var folder = Directory.CreateTempSubdirectory("nsb-").FullName;
        try {
            StringAssert.StartsWith(Assert.ThrowsException<Exception>(() => Live.Cases(folder)).Message, "no cases in");
            foreach (var (steps, why) in new[] {
                ("[]", "x has no steps"),
                ("""[{"op": "state", "start": "s", "expect": "running"}]""", "x: s expects something and is never joined"),
            }) {
                File.WriteAllText(Path.Combine(folder, "x.json"), "{\"steps\": " + steps + "}");
                Assert.AreEqual(why, Assert.ThrowsException<Exception>(() => Live.StepsOf("x", folder)).Message);
            }
        } finally {
            Live.DeleteTree(folder);
        }
    }
}
