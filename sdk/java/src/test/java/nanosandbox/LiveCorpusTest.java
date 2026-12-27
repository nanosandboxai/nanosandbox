package nanosandbox;

import static org.junit.jupiter.api.Assertions.assertEquals;

import java.nio.file.Path;
import java.util.List;
import java.util.Set;
import java.util.TreeSet;
import java.util.stream.Stream;
import org.junit.jupiter.api.AfterAll;
import org.junit.jupiter.api.BeforeAll;
import org.junit.jupiter.api.Test;
import org.junit.jupiter.api.condition.EnabledIfEnvironmentVariable;
import org.junit.jupiter.api.io.TempDir;
import org.junit.jupiter.params.ParameterizedTest;
import org.junit.jupiter.params.provider.MethodSource;

/**
 * The shared live corpus, one test for each case (see {@link LiveSupport}).
 *
 * <pre>NANOSB_E2E=1 mvn -f sdk/java/pom.xml test -Dtest=LiveCorpusTest</pre>
 */
@EnabledIfEnvironmentVariable(named = "NANOSB_E2E", matches = "1", disabledReason = LiveSupport.WHY_NOT)
class LiveCorpusTest {
  private static final String RUN = LiveSupport.run("jv");
  private static final Set<String> OPS = ops();
  private static LiveSupport.Helper helper;

  private static Set<String> ops() {
    Set<String> ops = new TreeSet<>(new LiveOps(null, null).ops.keySet());
    ops.addAll(LiveSupport.Case.OWN);
    return ops;
  }

  @BeforeAll
  static void start() throws Exception {
    helper = new LiveSupport.Helper();
  }

  @AfterAll
  static void stop() throws Exception {
    if (helper != null) {
      try {
        assertEquals(List.of(), LiveSupport.cleanUp(helper.socket, RUN), "left behind");
      } finally {
        helper.close();
      }
    }
  }

  @Test
  void onlyWhatIsListedIsMissing() {
    Set<String> missing = new TreeSet<>();
    for (String name : LiveSupport.cases()) {
      Set<String> ops = LiveSupport.missingFor(name, OPS);
      if (!ops.isEmpty()) {
        System.err.println("MISSING " + name + ": this SDK has no " + String.join(", ", ops));
        missing.addAll(ops);
      }
    }
    assertEquals(LiveSupport.missingOps("java"), missing);
  }

  static Stream<String> cases() {
    return LiveSupport.cases().stream()
        .filter(name -> LiveSupport.missingFor(name, OPS).isEmpty());
  }

  @ParameterizedTest(name = "{0}")
  @MethodSource("cases")
  void live(String name, @TempDir Path folder) throws Exception {
    try {
      LiveSupport.thenCleanUp(
          () -> {
            SandboxClient client =
                LiveSupport.limited("connect", 30, () -> SandboxClient.connect(helper.socket));
            LiveSupport.Case run = new LiveSupport.Case(name, RUN, folder);
            run.run(new LiveOps(client, run).ops);
          },
          () -> LiveSupport.cleanUp(helper.socket, RUN));
    } catch (AssertionError e) {
      throw new AssertionError(name + ": " + e.getMessage() + "\n--- the helper\n" + helper.log());
    }
  }
}
