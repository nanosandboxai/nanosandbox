package nanosandbox;

import org.junit.jupiter.api.Test;
import org.junit.jupiter.api.condition.EnabledIfEnvironmentVariable;

/** The first use of the SDK: {@link LiveSupport#firstUse}. */
@EnabledIfEnvironmentVariable(named = "NANOSB_E2E", matches = "1", disabledReason = LiveSupport.WHY_NOT)
class FirstUseTest {
  @Test
  void downloadInstallStartAndRun() throws Exception {
    LiveSupport.firstUse(FirstUseTest.class.getName(), LiveSupport.run("jv"));
  }

  public static void main(String[] args) throws Exception {
    LiveSupport.firstUseProgram(
        args[0],
        (socket, spec) ->
            SandboxClient.connect(socket).create(spec).exec("echo", new String[] {"first"}));
  }
}
