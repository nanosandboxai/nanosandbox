/// <summary>Unit tests of Live.cs, the support of the live tests: no helper, no sandbox.</summary>
[TestClass]
public class LiveSupportTest {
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
