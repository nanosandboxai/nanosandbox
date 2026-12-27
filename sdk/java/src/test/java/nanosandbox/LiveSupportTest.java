package nanosandbox;

import static org.junit.jupiter.api.Assertions.assertEquals;
import static org.junit.jupiter.api.Assertions.assertThrows;
import static org.junit.jupiter.api.Assertions.assertTrue;

import java.nio.file.Files;
import java.nio.file.Path;
import java.util.List;
import java.util.concurrent.atomic.AtomicBoolean;
import org.junit.jupiter.api.Test;
import org.junit.jupiter.api.io.TempDir;

/** Unit tests of {@link LiveSupport}, of Java and Kotlin: no helper, no sandbox. */
class LiveSupportTest {
  private static LiveSupport.Work fail(String message) {
    return () -> {
      throw new AssertionError(message);
    };
  }

  private static String failure(LiveSupport.Work work, LiveSupport.Work clean) {
    return assertThrows(AssertionError.class, () -> LiveSupport.thenCleanUp(work, clean)).getMessage();
  }

  @Test
  void aFailureAndAFailedCleanUpAreBothReported() {
    assertEquals(
        "the real one\n--- the clean-up failed: the other",
        failure(fail("the real one"), fail("the other")));
    AtomicBoolean cleaned = new AtomicBoolean();
    assertEquals("the real one", failure(fail("the real one"), () -> cleaned.set(true)));
    assertTrue(cleaned.get());
    assertEquals("the clean-up failed: the other", failure(() -> {}, fail("the other")));
  }

  @Test
  void onlyTheExactRunIdIsOurs() {
    List<String> names = List.of("go1", "go1-a", "go1x", "go10-a", "ago1", "go");
    assertEquals(
        List.of("go1", "go1-a"), names.stream().filter(n -> LiveSupport.ofRun(n, "go1")).toList());
  }

  @Test
  void aCorpusThatChecksNothingIsRefused(@TempDir Path folder) throws Exception {
    AssertionError none = assertThrows(AssertionError.class, () -> LiveSupport.cases(folder));
    assertTrue(none.getMessage().startsWith("no cases in"), none.getMessage());
    for (List<String> bad :
        List.of(
            List.of("[]", "x has no steps"),
            List.of(
                "[{\"op\": \"state\", \"start\": \"s\", \"expect\": \"running\"}]",
                "x: s expects something and is never joined"))) {
      Files.writeString(folder.resolve("x.json"), "{\"steps\": " + bad.get(0) + "}");
      AssertionError refused =
          assertThrows(AssertionError.class, () -> LiveSupport.stepsOf("x", folder));
      assertEquals(bad.get(1), refused.getMessage());
    }
  }
}
