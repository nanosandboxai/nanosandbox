package nanosandbox;

import static nanosandbox.LiveSupport.digest;
import static nanosandbox.LiveSupport.logLines;
import static nanosandbox.LiveSupport.pick;
import static nanosandbox.LiveSupport.resultOf;

import java.time.Duration;
import java.util.Arrays;
import java.util.List;
import java.util.Map;
import java.util.TreeMap;
import java.util.function.Consumer;

/** The steps of the live corpus, through the methods of the Java SDK. */
final class LiveOps {
  private final SandboxClient client;
  private final LiveSupport.Case run;
  private final StringBuilder console = new StringBuilder();
  private Sandbox.AttachSession session;

  /**
   * Every step this SDK can do. One that is not here must be {@code missing}
   * for this language in live-methods.json.
   */
  final Map<String, LiveSupport.Op> ops = new TreeMap<>();

  private interface Call {
    void run(Sandbox box, Json step) throws Exception;
  }

  private interface Ask {
    Json run(Sandbox box, Json step) throws Exception;
  }

  private interface Stream {
    int run(Consumer<Json> onEvent) throws Exception;
  }

  /** A step that answers nothing. */
  private void done(String op, Call call) {
    ops.put(
        op,
        step -> {
          call.run(client.sandbox(step.getStr("box")), step);
          return null;
        });
  }

  private void ask(String op, Ask call) {
    ops.put(op, step -> call.run(client.sandbox(step.getStr("box")), step));
  }

  LiveOps(SandboxClient client, LiveSupport.Case run) {
    this.client = client;
    this.run = run;
    if (run != null) {
      run.atEnd.add(
          () -> {
            if (session != null) {
              session.close();
            }
          });
    }

    ops.put("create", this::create);
    ask("state", (box, s) -> Json.ofString(box.state()));
    ask("get", (box, s) -> LiveSupport.get(s, () -> client.get(s.getStr("box"))));
    ops.put("list", s -> run.states(client.list(true)));
    done("start", (box, s) -> box.start());
    done("stop", (box, s) -> box.stop(s.getBool("force")));
    done("restart", (box, s) -> box.restart());
    done("pause", (box, s) -> box.pause());
    done("resume", (box, s) -> box.resume());
    done("kill_with", (box, s) -> box.killWith((int) s.getInt("signal")));
    ask("wait", (box, s) -> {
      Sandbox.WaitResult res = box.wait(Duration.ofSeconds(s.getInt("timeout")));
      Json out = Json.object();
      out.set("exit_code", Json.ofNumber(res.exitCode()));
      out.set("state", Json.ofString(res.state()));
      return out;
    });
    done("wait_until_stopped", (box, s) ->
        box.waitUntilStopped(Duration.ofSeconds(s.getInt("timeout"))));
    done("remove", (box, s) -> box.remove(s.getBool("force")));

    ask("exec", (box, s) -> resultOf(box.exec(s.getStr("command"), args(s)), s));
    ask("exec_with", (box, s) -> resultOf(box.execWith(s.get("request")), s));
    ask("shell", (box, s) -> resultOf(box.shell(s.getStr("script")), s));
    ask("exec_stream", (box, s) ->
        streamed(s, on -> box.execStream(pick(s, "command", "args"), on)));

    done("attach", (box, s) -> session = box.attachSession());
    done("attach_input", (box, s) -> session.sendInput(s.getStr("data")));
    done("attach_resize", (box, s) ->
        session.resize((int) s.getInt("cols"), (int) s.getInt("rows")));
    done("attach_read", (box, s) -> {
      while (console.indexOf(s.getStr("until")) < 0) {
        Json event = session.readEvents();
        if (event.isNull()) {
          throw new AssertionError("the console ended: " + console);
        }
        if (event.has("data")) {
          console.append(event.getStr("data"));
        }
      }
    });
    done("attach_end", (box, s) -> {
      while (!session.readEvents().isNull()) {
        // the rest of the output
      }
    });

    ask("fs_read", (box, s) -> digest(box.fsRead(s.getStr("path"))));
    ask("fs_read_to_string", (box, s) -> {
      String text = box.fsReadToString(s.getStr("path"));
      return s.getBool("digest") ? digest(text) : Json.ofString(text);
    });
    done("fs_write", (box, s) -> {
      byte[] data = LiveSupport.data(s);
      int size = s.has("pieces") ? (int) s.getInt("pieces") : data.length;
      for (int at = 0; at < data.length; at += size) {
        byte[] piece = Arrays.copyOfRange(data, at, Math.min(at + size, data.length));
        box.fsWrite(s.getStr("path"), piece, s.getBool("append") || at > 0);
      }
    });
    done("fs_write_stream", (box, s) ->
        box.fsWriteStream(s.getStr("path"), LiveSupport.data(s), (int) s.getInt("chunk")));
    ask("fs_list", (box, s) -> {
      Json out = Json.object();
      for (Json entry : box.fsList(s.getStr("path"))) {
        out.set(
            entry.getStr("name"),
            entry.getBool("is_dir") ? Json.ofString("dir") : entry.get("size"));
      }
      return out;
    });
    ask("fs_stat", (box, s) -> pick(box.fsStat(s.getStr("path")), "is_dir", "size"));
    ask("fs_exists", (box, s) -> Json.ofBool(box.fsExists(s.getStr("path"))));
    done("fs_mkdir", (box, s) -> box.fsMkdir(s.getStr("path"), s.getBool("recursive")));
    done("fs_remove", (box, s) -> box.fsRemove(s.getStr("path")));
    done("fs_remove_dir", (box, s) -> box.fsRemoveDir(s.getStr("path"), s.getBool("recursive")));
    done("fs_copy", (box, s) -> box.fsCopy(s.getStr("from"), s.getStr("to")));
    done("fs_rename", (box, s) -> box.fsRename(s.getStr("from"), s.getStr("to")));
    done("fs_copy_from_host", (box, s) ->
        box.fsCopyFromHost(s.getStr("host_path"), s.getStr("path")));
    done("fs_copy_to_host", (box, s) ->
        box.fsCopyToHost(s.getStr("path"), s.getStr("host_path")));

    ask("logs", (box, s) -> logLines(box.logs((int) s.getInt("tail")), s));
    ask("logs_with", (box, s) -> logLines(box.logsWith(0, cursor(box, s), s.getStr("source")), s));
    ask("logs_follow", (box, s) -> {
      Json got = Json.array();
      box.logsFollow(
          line -> {
            if (line.getStr("data").startsWith(s.getStr("prefix"))) {
              got.add(line.get("data"));
              run.collect(s, line.getStr("data") + "\n");
            }
          },
          0);
      return got;
    });
    ask("metrics", (box, s) -> pick(box.metrics(), "cpus", "memory_total_bytes"));

    done("volume_create", (box, s) -> {
      Json volume = box.volumeCreate(s.getStr("volume"), null);
      if (s.has("save")) {
        run.vars.put(s.getStr("save"), volume.getStr("dir"));
      }
    });
    ask("volume_list", (box, s) -> run.ours(box.volumeList(), "name"));
    ask("volume_get", (box, s) -> box.volumeGet(s.getStr("volume")).get("name"));
    done("volume_remove", (box, s) -> box.volumeRemove(s.getStr("volume")));
    done("secret_set", (box, s) -> box.secretSet(s.getStr("key"), s.getStr("value")));
    ask("secret_list", (box, s) -> {
      Json out = Json.object();
      for (Json secret : box.secretList()) {
        String value = secret.getStr("value");
        out.set(secret.getStr("key"), Json.ofString(value == null ? "" : value));
      }
      return out;
    });
    done("secret_remove", (box, s) -> box.secretRemove(s.getStr("key")));
    ask("snapshot_create", (box, s) -> box.snapshotCreate(s.getStr("snapshot")).get("id"));
    ops.put("snapshots", s -> run.ours(client.snapshots(), "id"));
    done("snapshot_restore", (box, s) -> {
      run.names.add(s.getStr("to"));
      box.snapshotRestore(s.getStr("snapshot"), s.getStr("to"));
    });
    done("snapshot_remove", (box, s) -> box.snapshotRemove(s.getStr("snapshot")));
  }

  private Json create(Json step) throws Exception {
    run.names.add(step.getStr("box"));
    Json spec = LiveSupport.spec(step.getStr("box"));
    step.get("spec").asObject().forEach(spec::set);
    client.create(spec);
    return null;
  }

  private static String[] args(Json step) {
    return step.getArr("args").stream().map(Json::asString).toArray(String[]::new);
  }

  private Json streamed(Json step, Stream call) throws Exception {
    Map<String, StringBuilder> got =
        Map.of("stdout", new StringBuilder(), "stderr", new StringBuilder());
    int code =
        call.run(
            event -> {
              StringBuilder out = got.get(event.getStr("event"));
              if (out != null) {
                out.append(event.getStr("data"));
                run.collect(step, event.getStr("data"));
              }
            });
    return resultOf(code, got.get("stdout").toString(), got.get("stderr").toString(), step);
  }

  /** The cursor after the line {@code after}, -1 for none. */
  private static int cursor(Sandbox box, Json step) throws Exception {
    if (!step.has("after")) {
      return -1;
    }
    List<Json> lines = box.logsWith(0, -1, null);
    Json line =
        lines.stream().filter(l -> step.getStr("after").equals(l.getStr("data"))).findFirst().get();
    return (int) line.getInt("cursor") + 1;
  }
}
