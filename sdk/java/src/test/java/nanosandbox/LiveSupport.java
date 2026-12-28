package nanosandbox;

import java.io.IOException;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.nio.file.Path;
import java.security.MessageDigest;
import java.security.NoSuchAlgorithmException;
import java.security.SecureRandom;
import java.time.Duration;
import java.util.ArrayList;
import java.util.Comparator;
import java.util.HashMap;
import java.util.HexFormat;
import java.util.LinkedHashSet;
import java.util.List;
import java.util.Map;
import java.util.Set;
import java.util.TreeMap;
import java.util.TreeSet;
import java.util.concurrent.Callable;
import java.util.concurrent.ConcurrentHashMap;
import java.util.concurrent.ExecutionException;
import java.util.concurrent.Future;
import java.util.concurrent.FutureTask;
import java.util.concurrent.TimeUnit;
import java.util.concurrent.TimeoutException;
import java.util.regex.Matcher;
import java.util.regex.Pattern;
import java.util.stream.Collectors;
import java.util.stream.Stream;

/**
 * What the live tests of the Java and of the Kotlin SDK share: a real helper,
 * limits on every wait, the report of a failure, and the reading and running
 * of the shared live corpus (sdk/conformance/live/*.json; its format is in
 * sdk/conformance/README.md, "The live corpus"). The steps themselves go
 * through each SDK's own methods: {@link LiveOps} here, Live.kt in Kotlin.
 */
public final class LiveSupport {
  public static final boolean ENABLED = "1".equals(System.getenv("NANOSB_E2E"));
  public static final String WHY_NOT = "a live test: set NANOSB_E2E=1 to run it (docs/ci.md)";
  public static final String IMAGE = env("NANOSB_TEST_IMAGE", "library/alpine:latest");

  private static String run;

  /** Seconds for a step, and for a create: the first one pulls the image. */
  public static final int LIMIT = 60;

  public static final int CREATE_LIMIT = 180;

  private LiveSupport() {}

  /**
   * Part of every name the tests give: scripts/sdk/live.py removes what is left
   * by it. {@code code} is the language's, for a run without live.py.
   */
  public static synchronized String run(String code) {
    if (run == null) {
      run = env("NANOSB_LIVE_RUN", code + "%08x".formatted(new SecureRandom().nextInt()));
    }
    return run;
  }

  static String env(String name, String otherwise) {
    String value = System.getenv(name);
    return value == null || value.isEmpty() ? otherwise : value;
  }

  /**
   * The helper to test. One that is asked for and missing is a failure, never a
   * reason to take another one, to download one or to skip.
   */
  public static String helperBin() {
    String asked = env("NANOSB_RUNTIME_BIN", null);
    if (asked != null && !Files.isRegularFile(Path.of(asked))) {
      throw new AssertionError("NANOSB_RUNTIME_BIN=" + asked + ": there is no such helper");
    }
    String found = ManagedRuntime.findRuntimeBin();
    if (found == null) {
      throw new AssertionError("no nanosb-runtime: set NANOSB_RUNTIME_BIN or NANOSB_HOME");
    }
    return found;
  }

  static <T> Future<T> background(Callable<T> work) {
    FutureTask<T> task = new FutureTask<>(work);
    Thread thread = new Thread(task);
    thread.setDaemon(true);
    thread.start();
    return task;
  }

  static <T> T finish(String what, int seconds, Future<T> task) throws Exception {
    try {
      return task.get(seconds, TimeUnit.SECONDS);
    } catch (TimeoutException e) {
      throw new AssertionError("no end after " + seconds + " s: " + what);
    } catch (ExecutionException e) {
      if (e.getCause() instanceof Error error) {
        throw error;
      }
      throw (Exception) e.getCause();
    }
  }

  /** The result of {@code work}, or a failure when it takes too long. */
  public static <T> T limited(String what, int seconds, Callable<T> work) throws Exception {
    return finish(what, seconds, background(work));
  }

  static String tail(Path file) {
    try {
      String text = new String(Files.readAllBytes(file), StandardCharsets.UTF_8);
      List<String> lines = text.lines().toList();
      return String.join("\n", lines.subList(Math.max(0, lines.size() - 40), lines.size()));
    } catch (IOException e) {
      return "(" + e + ")";
    }
  }

  /** Whether the first use must not see this variable; live.py shows the helper's log. */
  static boolean isSetting(String variable) {
    String name = variable.toUpperCase();
    return name.startsWith("NANOSB_") && !name.equals("NANOSB_HELPER_LOG");
  }

  /** What the runtime says about these sandboxes. */
  public static String boxLogs(Iterable<String> names) {
    Path home =
        ManagedRuntime.nanosbHome(
            WindowsPipe.isWindows(), System.getenv(), System.getProperty("user.home"));
    StringBuilder out = new StringBuilder();
    for (String name : names) {
      for (String file : List.of("state.json", "logs/supervisor.log")) {
        Path path = home.resolve("sandboxes").resolve(name).resolve(file);
        if (Files.exists(path)) {
          out.append("\n--- ").append(name).append('/').append(file).append('\n').append(tail(path));
        }
      }
    }
    return out.toString();
  }

  /** {@code limited}, whose failure shows what the runtime says about {@code names}. */
  public static <T> T withLogs(List<String> names, String what, int seconds, Callable<T> work) {
    try {
      return limited(what, seconds, work);
    } catch (Exception | AssertionError e) {
      throw new AssertionError(e + boxLogs(names), e);
    }
  }

  /** Whether a sandbox, volume or snapshot is of this run: exactly its id. */
  static boolean ofRun(String name, String run) {
    return name.equals(run) || name.startsWith(run + "-");
  }

  /**
   * Removes every sandbox of {@code run}, and its snapshots and volumes. Returns
   * the names of the sandboxes.
   */
  public static List<String> cleanUp(String socket, String run) throws Exception {
    return limited("clean up", LIMIT, () -> removeAll(SandboxClient.connect(socket), run));
  }

  private static List<String> removeAll(SandboxClient client, String run) throws Exception {
    for (Json snapshot : client.snapshots()) {
      String of = snapshot.getStr("sandbox");
      if (ofRun(snapshot.getStr("id"), run) || ofRun(of, run)) {
        client.sandbox(of).snapshotRemove(snapshot.getStr("id"));
      }
    }
    List<String> names =
        client.list(true).stream().map(s -> s.getStr("name")).filter(n -> ofRun(n, run)).toList();
    for (String name : names) {
      Sandbox box = client.sandbox(name);
      try { // a running sandbox answers for the volumes
        for (Json volume : box.volumeList()) {
          if (ofRun(volume.getStr("name"), run)) {
            box.volumeRemove(volume.getStr("name"));
          }
        }
      } catch (NanosbError ended) {
        // it has ended
      }
      box.remove(true);
    }
    return names;
  }

  /** What can fail. */
  @FunctionalInterface
  public interface Work {
    void run() throws Exception;
  }

  /**
   * {@code work}, then {@code clean} however that ended. When both fail, both
   * are reported.
   */
  public static void thenCleanUp(Work work, Work clean) {
    AssertionError failure = null;
    try {
      work.run();
    } catch (Exception | AssertionError e) {
      failure = new AssertionError(e.getMessage() == null ? e.toString() : e.getMessage(), e);
    }
    try {
      clean.run();
    } catch (Exception | AssertionError e) {
      String real = failure == null ? "" : failure.getMessage() + "\n--- ";
      failure = new AssertionError(real + "the clean-up failed: " + e.getMessage(), failure == null ? e : failure);
    }
    if (failure != null) {
      throw failure;
    }
  }

  public static void deleteTree(Path dir) {
    try (Stream<Path> files = Files.walk(dir)) {
      for (Path file : files.sorted(Comparator.reverseOrder()).toList()) {
        Files.deleteIfExists(file);
      }
    } catch (IOException ignored) {
      // best effort: Windows can hold a file for a moment
    }
  }

  /**
   * A helper of our own whose output is kept, for the report of a failure
   * ({@code ManagedRuntime} is tested by the smoke and the first-use test).
   */
  public static final class Helper implements AutoCloseable {
    public final String socket;
    private final Path dir;
    private final Path log;
    private final Process process;

    public Helper() throws Exception {
      String binary = helperBin();
      dir = Files.createTempDirectory("nsb-" + env("NANOSB_LIVE_RUN", "live") + "-");
      Path endpoint = dir.resolve("helper.sock");
      socket = endpoint.toString();
      log = dir.resolve("helper.log");
      ProcessBuilder serve =
          new ProcessBuilder(binary, "serve", "--socket", socket)
              .redirectErrorStream(true)
              .redirectOutput(log.toFile());
      serve.environment().remove("NANOSB_HELPER_LOG"); // its log comes here
      process = serve.start();
      long deadline = System.nanoTime() + Duration.ofSeconds(30).toNanos();
      while (!Files.exists(endpoint)) {
        if (process.waitFor(50, TimeUnit.MILLISECONDS) || System.nanoTime() > deadline) {
          String said = log();
          close();
          throw new AssertionError(binary + " serves no socket; it said:\n" + said);
        }
      }
    }

    public String log() {
      return tail(log);
    }

    @Override
    public void close() throws Exception {
      process.destroy();
      if (!process.waitFor(5, TimeUnit.SECONDS)) {
        process.destroyForcibly().waitFor(5, TimeUnit.SECONDS);
      }
      deleteTree(dir);
    }
  }

  // ---- JSON ---------------------------------------------------------------

  static byte[] dataOf(Json spec) {
    if (spec.kind() == Json.Kind.STRING) {
      return spec.asString().getBytes(StandardCharsets.UTF_8);
    }
    if (spec.has("repeat")) {
      String text = spec.getStr("repeat").repeat((int) spec.getInt("times"));
      return text.getBytes(StandardCharsets.UTF_8);
    }
    byte[] out = new byte[(int) spec.getInt("random")];
    int x = (int) spec.getInt("seed");
    for (int i = 0; i < out.length; i++) {
      x = x * 1664525 + 1013904223;
      out[i] = (byte) (x >>> 24);
    }
    return out;
  }

  public static byte[] data(Json step) {
    return dataOf(step.get("data"));
  }

  public static Json digest(byte[] data) {
    try {
      Json out = Json.object();
      out.set("bytes", Json.ofNumber(data.length));
      byte[] sum = MessageDigest.getInstance("SHA-256").digest(data);
      out.set("sha256", Json.ofString(HexFormat.of().formatHex(sum)));
      return out;
    } catch (NoSuchAlgorithmException e) {
      throw new IllegalStateException(e);
    }
  }

  public static Json digest(String text) {
    return digest(text.getBytes(StandardCharsets.UTF_8));
  }

  /** An object with these fields of {@code from}. */
  public static Json pick(Json from, String... keys) {
    Json out = Json.object();
    for (String key : keys) {
      out.set(key, from.get(key));
    }
    return out;
  }

  /** What exec and its relatives answered, as the corpus expects it. */
  public static Json resultOf(long exitCode, String stdout, String stderr, Json step) {
    Json out = Json.object();
    out.set("exit_code", Json.ofNumber(exitCode));
    boolean digest = step.getBool("digest");
    out.set("stdout", digest ? digest(stdout) : Json.ofString(stdout));
    out.set("stderr", digest ? digest(stderr) : Json.ofString(stderr));
    return out;
  }

  public static Json resultOf(Json answer, Json step) {
    return resultOf(
        answer.getInt("exit_code"), answer.getStr("stdout"), answer.getStr("stderr"), step);
  }

  public static Json strings(Iterable<String> items) {
    Json out = Json.array();
    items.forEach(item -> out.add(Json.ofString(item)));
    return out;
  }

  /** The value as text that is the same for equal values: keys in order. */
  static String canonical(Json value) {
    return switch (value.kind()) {
      case OBJECT ->
          new TreeMap<>(value.asObject())
              .entrySet().stream()
                  .map(e -> Json.ofString(e.getKey()).stringify() + ":" + canonical(e.getValue()))
                  .collect(Collectors.joining(",", "{", "}"));
      case ARRAY ->
          value.asArray().stream()
              .map(LiveSupport::canonical)
              .collect(Collectors.joining(",", "[", "]"));
      default -> value.stringify();
    };
  }

  private static final Pattern VARIABLE = Pattern.compile("\\$\\{(\\w+)}");

  static String filled(String text, Map<String, String> vars) {
    return VARIABLE
        .matcher(text)
        .replaceAll(m -> Matcher.quoteReplacement(vars.getOrDefault(m.group(1), m.group())));
  }

  static Json filled(Json value, Map<String, String> vars) {
    switch (value.kind()) {
      case STRING:
        return Json.ofString(filled(value.asString(), vars));
      case ARRAY:
        Json array = Json.array();
        value.asArray().forEach(item -> array.add(filled(item, vars)));
        return array;
      case OBJECT:
        Json object = Json.object();
        value.asObject().forEach((key, item) -> object.set(filled(key, vars), filled(item, vars)));
        return object;
      default:
        return value;
    }
  }

  // ---- the corpus ---------------------------------------------------------

  /** {@code sdk/conformance}, from the repository, sdk/java or sdk/kotlin. */
  private static Path conformance() {
    for (String path : List.of("sdk/conformance", "../conformance", "conformance")) {
      if (Files.isDirectory(Path.of(path, "live"))) {
        return Path.of(path);
      }
    }
    throw new AssertionError("no sdk/conformance/live near " + Path.of("").toAbsolutePath());
  }

  private static Json read(Path file) {
    try {
      return Json.parse(Files.readString(file));
    } catch (IOException e) {
      throw new AssertionError(e);
    }
  }

  static List<Json> stepsOf(String name) {
    return stepsOf(name, conformance().resolve("live"));
  }

  /** The steps of a case. One that checks nothing is refused. */
  static List<Json> stepsOf(String name, Path folder) {
    List<Json> steps = read(folder.resolve(name + ".json")).getArr("steps");
    if (steps.isEmpty()) {
      throw new AssertionError(name + " has no steps");
    }
    Set<String> joined =
        steps.stream()
            .filter(s -> "join".equals(s.getStr("op")))
            .map(s -> s.getStr("of"))
            .collect(Collectors.toSet());
    for (Json step : steps) {
      String start = step.getStr("start");
      if (start != null && !joined.contains(start) && (step.has("expect") || step.has("error"))) {
        throw new AssertionError(name + ": " + start + " expects something and is never joined");
      }
    }
    return steps;
  }

  public static List<String> cases() {
    return cases(conformance().resolve("live"));
  }

  static List<String> cases(Path folder) {
    try (Stream<Path> files = Files.list(folder)) {
      List<String> names =
          files
              .map(file -> file.getFileName().toString())
              .filter(name -> name.endsWith(".json"))
              .map(name -> name.substring(0, name.length() - 5))
              .sorted()
              .toList();
      if (names.isEmpty()) {
        throw new AssertionError("no cases in " + folder);
      }
      return names;
    } catch (IOException e) {
      throw new AssertionError(e);
    }
  }

  /** The steps live-methods.json says the SDK of {@code language} has no method for. */
  public static Set<String> missingOps(String language) {
    Set<String> out = new TreeSet<>();
    read(conformance().resolve("live-methods.json"))
        .get("ops")
        .asObject()
        .forEach(
            (op, entry) -> {
              if (entry.getArr("missing").stream().anyMatch(l -> language.equals(l.asString()))) {
                out.add(op);
              }
            });
    return out;
  }

  /** The steps of a case that {@code ops} does not have. */
  public static Set<String> missingFor(String name, Set<String> ops) {
    Set<String> out = new TreeSet<>();
    stepsOf(name).forEach(step -> out.add(step.getStr("op")));
    out.remove("join");
    out.removeAll(ops);
    return out;
  }

  /** One step: its answer as JSON, null when it has none. */
  @FunctionalInterface
  public interface Op {
    Json run(Json step) throws Exception;
  }

  /** One run of one case. */
  public static final class Case {
    public final String run;
    public final Map<String, String> vars = new ConcurrentHashMap<>();

    /** The sandboxes it made, for the report. */
    public final Set<String> names = new LinkedHashSet<>();

    /** What to do after the last step, or after the one that failed. */
    public final List<Runnable> atEnd = new ArrayList<>();

    private final List<Json> steps;
    private final Map<String, Op> ops = new HashMap<>();
    private final Map<String, Future<Void>> tasks = new HashMap<>();
    private final Map<String, StringBuffer> output = new ConcurrentHashMap<>();

    public Case(String name, String run, Path folder) {
      this.run = run;
      steps = stepsOf(name);
      vars.putAll(Map.of("run", run, "image", IMAGE, "tmp", folder.toString()));
      ops.put("seen", this::seen);
      ops.put("host_read", step -> Json.ofString(Files.readString(Path.of(step.getStr("path")))));
      ops.put(
          "host_write",
          step -> {
            Files.write(Path.of(step.getStr("path")), data(step));
            return null;
          });
    }

    /** What the case runs of itself; the others are the SDK's. */
    public static final Set<String> OWN = Set.of("seen", "host_read", "host_write");

    public void run(Map<String, Op> sdk) {
      ops.putAll(sdk);
      try {
        for (int i = 0; i < steps.size(); i++) {
          try {
            step(steps.get(i));
          } catch (Exception | AssertionError e) {
            String step = steps.get(i).stringify();
            throw new AssertionError(
                "step " + (i + 1) + ", " + step.substring(0, Math.min(600, step.length())) + ":\n"
                    + e + boxLogs(names));
          }
        }
      } finally {
        atEnd.forEach(Runnable::run);
      }
    }

    private void step(Json step) throws Exception {
      String op = step.getStr("op");
      int limit = "create".equals(op) ? CREATE_LIMIT : LIMIT;
      if (step.has("limit")) {
        limit = (int) step.getInt("limit");
      }
      if ("join".equals(op)) {
        finish(step.getStr("of"), limit, tasks.get(step.getStr("of")));
      } else if (step.has("start")) {
        output.put(step.getStr("start"), new StringBuffer());
        tasks.put(step.getStr("start"), background(() -> check(step)));
      } else {
        limited(op, limit, () -> check(step));
      }
    }

    private Void check(Json step) throws Exception {
      for (int i = 0; i < Math.max(1, step.getInt("times")); i++) {
        Map<String, String> names = new HashMap<>(vars);
        names.put("i", Integer.toString(i));
        Json now = filled(step, names);
        String error = now.getStr("error");
        Json got;
        try {
          got = ops.get(now.getStr("op")).run(now);
        } catch (NanosbError e) {
          if (e.code().equals(error)) {
            continue;
          }
          throw e;
        }
        String shown = got == null ? "null" : canonical(got);
        if (error != null) {
          throw new AssertionError("expected the error " + error + ", got " + cut(shown));
        }
        String wanted = canonical(now.get("expect"));
        if (!shown.equals(wanted)) {
          throw new AssertionError("expected " + cut(wanted) + "\ngot      " + cut(shown));
        }
      }
      return null;
    }

    private static String cut(String text) {
      return text.substring(0, Math.min(2000, text.length()));
    }

    /** Adds to what a step in the background has collected ({@code seen} reads it). */
    public void collect(Json step, String text) {
      if (step.has("start")) {
        output.get(step.getStr("start")).append(text);
      }
    }

    private Json seen(Json step) throws Exception {
      StringBuffer out = output.get(step.getStr("of"));
      long deadline = System.nanoTime() + Duration.ofSeconds(LIMIT - 5).toNanos();
      while (out.indexOf(step.getStr("text")) < 0) {
        if (System.nanoTime() > deadline) {
          throw new AssertionError("not seen; so far: " + out);
        }
        Thread.sleep(20);
      }
      return null;
    }

    /** name: state of this run's sandboxes; other tests may use the same machine. */
    public Json states(List<Json> sandboxes) {
      Json out = Json.object();
      for (Json info : sandboxes) {
        if (ofRun(info.getStr("name"), run)) {
          out.set(info.getStr("name"), info.get("state"));
        }
      }
      return out;
    }

    public Json ours(List<Json> items, String key) {
      return strings(
          items.stream().map(i -> i.getStr(key)).filter(id -> ofRun(id, run)).sorted().toList());
    }
  }

  /** What {@code get} says: with {@code until}, once the state is that one or the limit is near. */
  public static Json get(Json step, Callable<Json> ask) throws Exception {
    long deadline = System.nanoTime() + Duration.ofSeconds(LIMIT - 5).toNanos();
    String until = step.getStr("until");
    Json info = ask.call();
    while (until != null && !until.equals(info.getStr("state")) && System.nanoTime() < deadline) {
      Thread.sleep(50);
      info = ask.call();
    }
    Json out = pick(info, "name", "state", "labels");
    out.set("paused", Json.ofBool(info.getBool("paused")));
    return out;
  }

  public static Json logLines(List<Json> lines, Json step) {
    Json out = Json.array();
    long last = -1;
    for (Json line : lines) {
      if (line.getInt("cursor") <= last) {
        throw new AssertionError("cursors that do not rise: " + last + ", " + line.getInt("cursor"));
      }
      last = line.getInt("cursor");
      if (line.getStr("data").startsWith(step.getStr("prefix"))) {
        out.add(pick(line, "source", "data"));
      }
    }
    return out;
  }

  // ---- the first use --------------------------------------------------------

  /**
   * The first use of the SDK on a computer without the runtime: an empty
   * NANOSB_HOME. A program of its own does it ({@code mainClass}), since Java
   * can't change its own environment: once with a wrong sha256
   * ({@code refuse}), then for real ({@code run}).
   *
   * <p>NANOSB_LIVE_BUNDLE_URL is a web server with
   * {@code v<version>/nanosandbox-runtime-<os>-<arch>.*} and its
   * {@code .sha256}, as in a release; scripts/sdk/live.py builds the bundle and
   * serves it.
   */
  public static void firstUse(String mainClass, String run) throws Exception {
    String url = env("NANOSB_LIVE_BUNDLE_URL", null);
    if (url == null) {
      throw new AssertionError("NANOSB_LIVE_BUNDLE_URL is not set (scripts/sdk/live.py sets it)");
    }
    // Short: the sockets of a sandbox are below it. live.py gives one that it
    // finds again if this program is killed, and removes it.
    String given = env("NANOSB_LIVE_HOME", null);
    Path home = given == null ? Files.createTempDirectory("nsb") : Path.of(given);
    if (home.toFile().list().length > 0) {
      throw new AssertionError(home + " is not empty");
    }
    Path out = Files.createTempFile("nsb-live-", ".log");
    try {
      for (String mode : List.of("refuse", "run")) {
        ProcessBuilder program =
            new ProcessBuilder(
                Path.of(System.getProperty("java.home"), "bin", "java").toString(),
                "-cp",
                System.getProperty("java.class.path"),
                mainClass,
                mode);
        Map<String, String> env = program.environment();
        env.keySet().removeIf(LiveSupport::isSetting);
        env.put("NANOSB_HOME", home.toString());
        env.put("NANOSB_RUNTIME_URL", url);
        env.put("NANOSB_TEST_IMAGE", IMAGE);
        env.put("NANOSB_LIVE_RUN", run);
        if (mode.equals("refuse")) {
          env.put("NANOSB_RUNTIME_SHA256", "0".repeat(64));
        }
        Process process =
            program.redirectErrorStream(true).redirectOutput(out.toFile()).start();
        boolean ended = process.waitFor(CREATE_LIMIT + 180, TimeUnit.SECONDS);
        if (!ended) {
          process.descendants().forEach(ProcessHandle::destroyForcibly);
          process.destroyForcibly().waitFor(5, TimeUnit.SECONDS);
        }
        boolean passed = ended && process.exitValue() == 0;
        if (passed && mode.equals("refuse")) {
          passed = tail(out).contains("sha256 mismatch");
        }
        if (!passed) {
          throw new AssertionError(
              mainClass + " " + mode + (ended ? " failed" : " did not end") + ":\n" + tail(out));
        }
      }
    } finally {
      Files.deleteIfExists(out);
      if (given == null) {
        deleteTree(home);
      }
    }
  }

  /** A sandbox that runs {@code echo first}, through the SDK that is tested. */
  @FunctionalInterface
  public interface FirstCommand {
    /** The answer to {@code echo first} in a new sandbox made from {@code spec}. */
    Json run(String socket, Json spec) throws Exception;
  }

  /** The program that {@link #firstUse} starts. */
  public static void firstUseProgram(String mode, FirstCommand command) throws Exception {
    Path installed =
        Path.of(System.getenv("NANOSB_HOME"), "bin", ManagedRuntime.runtimeExe(WindowsPipe.isWindows()));
    String found = ManagedRuntime.findRuntimeBin();
    if (found != null) {
      throw new AssertionError(found + " would be used, and nothing installed");
    }
    if (mode.equals("refuse")) {
      try {
        limited("a bundle with the wrong sha256", 120, ManagedRuntime::start).close();
      } catch (IOException refused) {
        if (Files.exists(installed)) {
          throw new AssertionError("a bundle with the wrong sha256 was installed");
        }
        return;
      }
      throw new AssertionError("a bundle with the wrong sha256 was accepted");
    }
    try (ManagedRuntime rt = limited("install and start", 120, ManagedRuntime::start)) {
      if (!installed.toString().equals(ManagedRuntime.findRuntimeBin())) {
        throw new AssertionError("the runtime is not " + installed);
      }
      String socket = rt.socket.toString();
      String run = System.getenv("NANOSB_LIVE_RUN");
      thenCleanUp(
          () -> {
            Json got =
                withLogs(
                    List.of(run), "create and exec", CREATE_LIMIT, () -> command.run(socket, spec(run)));
            String wanted = canonical(resultOf(0, "first\n", "", Json.object()));
            if (!canonical(resultOf(got, Json.object())).equals(wanted)) {
              throw new AssertionError("got " + got.stringify());
            }
          },
          () -> cleanUp(socket, run));
    }
  }

  /** The least a sandbox needs: one vCPU and 256 MB. */
  public static Json spec(String name) {
    Json spec = Json.object();
    spec.set("image", Json.ofString(IMAGE));
    spec.set("name", Json.ofString(name));
    spec.set("cpus", Json.ofNumber(1));
    spec.set("memory_mb", Json.ofNumber(256));
    spec.set("detached", Json.ofBool(true));
    return spec;
  }
}
