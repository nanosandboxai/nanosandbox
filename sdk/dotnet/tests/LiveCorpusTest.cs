/// <summary>
/// The shared live corpus, one test for each case (see Live.cs).
///
///   NANOSB_E2E=1 dotnet test sdk/dotnet --filter LiveCorpusTest
/// </summary>
[TestClass]
public class LiveCorpusTest {
    private static readonly string run = "net" + Environment.ProcessId;
    private static LiveHelper? helper;

    [TestInitialize]
    public void Start() {
        Live.Only();
        helper ??= new LiveHelper();
    }

    [ClassCleanup(ClassCleanupBehavior.EndOfClass)]
    public static void Stop() {
        if (helper == null) {
            return;
        }
        try {
            CollectionAssert.AreEqual(new List<string>(), Live.CleanUp(helper.Socket, run), "left behind");
        } finally {
            helper.Dispose();
        }
    }

    [TestMethod]
    public void OnlyWhatIsListedIsMissing() {
        var missing = new SortedSet<string>(StringComparer.Ordinal);
        foreach (var name in Live.Cases()) {
            var ops = Live.MissingFor(name);
            if (ops.Count > 0) {
                Console.Error.WriteLine($"MISSING {name}: this SDK has no {string.Join(", ", ops)}");
                missing.UnionWith(ops);
            }
        }
        CollectionAssert.AreEqual(Live.MissingOps(), missing.ToList());
    }

    public static IEnumerable<object[]> Cases() =>
        Live.Cases().Where(name => Live.MissingFor(name).Count == 0).Select(name => new object[] { name });

    [TestMethod]
    [DynamicData(nameof(Cases), DynamicDataSourceType.Method)]
    public void Case(string name) {
        var folder = Directory.CreateTempSubdirectory("nsb-live-").FullName;
        try {
            var client = Live.Limited("connect", 30, () => SandboxClient.connect(helper!.Socket));
            new LiveCase(client, name, run, folder).Run();
        } catch (Exception e) {
            Assert.Fail($"{name}: {e.Message}\n--- the helper\n{helper!.Log()}");
        } finally {
            Live.DeleteTree(folder);
            Live.CleanUp(helper!.Socket, run);
        }
    }
}
