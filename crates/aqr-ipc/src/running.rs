//! `aqr --ipc` run as a frontend runs it ([`RunningJob`]): its process, the threads reading what
//! it tells into a [`Job`], the stop asked for (killed where it has not stopped in [`STOP`]),
//! and its questions answered (the answers given to all of a kind kept, a passphrase given up
//! taken as the user's). What is shown, and when it is looked at, is the frontend's.

use std::process::{Child, Command, ExitStatus};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Instant;

use serde_json::Value;

use crate::{Job, Run, STOP, Verb, ask};

/// `aqr` at work in a process of its own, read by threads of their own; of any thread.
pub struct RunningJob {
    /// What `aqr` tells, and what it is told.
    pub ipc: Job,
    /// The process of `aqr` (the name of the archive it writes goes by it: `NAME.PID.part`).
    pub pid: u32,
    child: Mutex<Child>,
    /// The threads reading its standard output and error, until they are joined.
    readers: Mutex<Vec<JoinHandle<()>>>,
    /// When the stop was asked for.
    stopping: Mutex<Option<Instant>>,
    /// The answers given to all of a kind.
    always: Mutex<Vec<(String, Value)>>,
}

impl RunningJob {
    /// Runs `run` (its `run` sent at once), of `verb`; the failure to start it as told.
    pub fn start(verb: Verb, run: Run) -> Result<Arc<RunningJob>, String> {
        let job = Self::spawn(verb, run.command, run.count)?;
        job.ipc.run(&run.args);
        Ok(job)
    }

    /// Starts `cmd` (`aqr --ipc` of [`crate::session_command`], its standard streams piped) of
    /// `verb` over `count` archives, no `run` sent yet ([`Job::run`] once the user has chosen;
    /// inventories meanwhile); the failure to start it as told. Of Windows, it has no console.
    pub fn spawn(verb: Verb, mut cmd: Command, count: usize) -> Result<Arc<RunningJob>, String> {
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            /// `CREATE_NO_WINDOW`: no console for it.
            const NO_WINDOW: u32 = 0x0800_0000;
            cmd.creation_flags(NO_WINDOW);
        }
        let mut child = cmd.spawn().map_err(|e| aqr_l10n::common::not_run(cmd.get_program().display(), e))?;
        let (out, err) = (child.stdout.take().expect("piped"), child.stderr.take().expect("piped"));
        let job = Arc::new(RunningJob {
            ipc: Job::new(verb, count, child.stdin.take()),
            pid: child.id(),
            child: Mutex::new(child),
            readers: Mutex::default(),
            stopping: Mutex::new(None),
            always: Mutex::default(),
        });
        let (j, k) = (job.clone(), job.clone());
        *job.readers.lock().unwrap() =
            vec![std::thread::spawn(move || j.ipc.read_out(out)), std::thread::spawn(move || k.ipc.read_err(err))];
        Ok(job)
    }

    /// Asks `aqr` to stop (its output being written removed); it is killed where it has not in
    /// [`STOP`] ([`RunningJob::done`]). Once: asked again, nothing.
    pub fn stop(&self) {
        let mut stopping = self.stopping.lock().unwrap();
        if stopping.is_none() {
            *stopping = Some(Instant::now());
            self.ipc.cancel();
        }
    }

    /// Whether the stop was asked for.
    pub fn stopping(&self) -> bool {
        self.stopping.lock().unwrap().is_some()
    }

    /// What `aqr` ended with, once it has and all it told is taken (its input closed then);
    /// killed where it was asked to stop over [`STOP`] ago. Asked again and again.
    pub fn done(&self) -> Option<ExitStatus> {
        let mut child = self.child.lock().unwrap();
        if self.stopping.lock().unwrap().is_some_and(|t| t.elapsed() > STOP) {
            _ = child.kill();
        }
        if !self.ipc.state.lock().unwrap().eof {
            return None;
        }
        let st = child.try_wait().ok().flatten()?;
        drop(child);
        self.ended();
        Some(st)
    }

    /// Waits for `aqr` to end, its input closed (where nothing runs, that ends it): what it ended
    /// with (`None`: unknown), all it told taken.
    pub fn wait(&self) -> Option<ExitStatus> {
        self.ipc.close();
        let st = self.child.lock().unwrap().wait().ok();
        self.ended();
        st
    }

    /// Kills `aqr` (where it has not ended) and waits for it, as [`RunningJob::wait`].
    pub fn kill(&self) -> Option<ExitStatus> {
        _ = self.child.lock().unwrap().kill();
        self.wait()
    }

    /// `aqr` gone: its input closed, the readers joined (its standard error read to its end).
    fn ended(&self) {
        self.ipc.close();
        let readers = std::mem::take(&mut *self.readers.lock().unwrap());
        for r in readers {
            _ = r.join();
        }
    }

    /// Answers the question `aqr` asked first, where there is one (whether there was): of the
    /// answer given before to all of its kind, else of what `asking` answers with (the value,
    /// and whether it goes for all of its kind). A passphrase not given (null) is the user's
    /// giving up: `aqr`'s error for it is not told ([`crate::State::cancelled`]). No lock is held
    /// while asking (a dialog's loop may look at the job meanwhile).
    pub fn answer_next(&self, asking: impl FnOnce(&Value) -> (Value, bool)) -> bool {
        let Some(q) = self.ipc.state.lock().unwrap().questions.pop_front() else { return false };
        let kind = q["kind"].as_str().unwrap_or("");
        let given = self.always.lock().unwrap().iter().find(|(k, _)| k == kind).map(|(_, a)| a.clone());
        let answer = given.unwrap_or_else(|| {
            let (answer, all) = asking(&q);
            if all {
                self.always.lock().unwrap().push((kind.into(), answer.clone()));
            }
            answer
        });
        if kind == ask::PASSPHRASE && answer.is_null() {
            self.ipc.state.lock().unwrap().cancelled = true;
        }
        self.ipc.answer(&q, answer);
        true
    }
}

#[cfg(test)]
mod tests {
    use std::io::{BufRead, Write};
    use std::process::Stdio;

    use serde_json::json;

    use super::*;
    use crate::{Outcome, outcome};

    /// Set for the test binary run again as a stand-in `aqr` ([`stand_in`]).
    const STAND_IN: &str = "AQR_IPC_TEST_STAND_IN";

    /// The test binary as a stand-in `aqr --ipc`: its `run` asked two overwrites and a
    /// passphrase, the answers told back on its standard error, then exiting 1 (the
    /// passphrase given up); the lines of the test harness are not messages, and are passed
    /// over.
    fn stand_in() -> Command {
        let mut cmd = Command::new(std::env::current_exe().unwrap());
        cmd.args(["--exact", "running::tests::stand_in_aqr", "--nocapture", "--test-threads=1"]);
        cmd.env(STAND_IN, "1").stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
        cmd
    }

    /// The stand-in itself (nothing where it is run as a test).
    #[test]
    fn stand_in_aqr() {
        if std::env::var_os(STAND_IN).is_none() {
            return;
        }
        let (stdin, stdout) = (std::io::stdin(), std::io::stdout());
        let mut lines = stdin.lock().lines();
        let mut out = stdout.lock();
        let mut said = |v: Value| {
            writeln!(out, "{v}").unwrap();
            out.flush().unwrap();
        };
        let mut next = || serde_json::from_str::<Value>(&lines.next().unwrap().unwrap()).unwrap();
        assert_eq!(next()["hello"], crate::VERSION);
        let run = next();
        assert_eq!(run["op"], "run");
        let r = run["q"].clone();
        said(json!({"r": r, "more": true, "event": "begin", "inputs": ["a"], "output": "a.aqr"}));
        for (q, kind) in [(1, "overwrite"), (2, "overwrite"), (3, "passphrase")] {
            said(json!({"q": q, "op": "ask", "kind": kind, "path": "a.aqr", "mode": "compress"}));
            let a = next();
            assert_eq!(a["r"], q);
            eprintln!("answer {q}: {}", a["value"]);
        }
        said(json!({"r": r, "error": {"kind": "passphrase", "message": "no passphrase given"}}));
        said(json!({"r": r, "exit": 1}));
        std::process::exit(1);
    }

    /// A job's questions answered as the frontends do: an answer to all of a kind not asked
    /// again, a passphrase given up taken as the user's (nothing told of it).
    #[test]
    fn answers_and_gives_up() {
        if std::env::var_os(STAND_IN).is_some() {
            return;
        }
        let run = Run { command: stand_in(), args: vec!["-c".into(), "a".into()], count: 2 };
        let job = RunningJob::start(Verb::Compress, run).unwrap();
        let mut asked = Vec::new();
        let start = Instant::now();
        let status = loop {
            assert!(start.elapsed() < std::time::Duration::from_secs(30), "the stand-in did not end");
            job.answer_next(|q| {
                asked.push(q["q"].clone());
                match q["kind"].as_str() {
                    Some(ask::OVERWRITE) => (json!(true), true),
                    _ => (Value::Null, false),
                }
            });
            if let Some(st) = job.done() {
                break st;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        };
        // (the second overwrite answered as the first, unasked)
        assert_eq!(asked, [json!(1), json!(3)]);
        assert!(!status.success());
        let s = job.ipc.state.lock().unwrap();
        assert!(s.cancelled && s.eof);
        // (the standard error read to its end once done)
        let log: Vec<&str> = s.log.iter().map(String::as_str).filter(|l| l.starts_with("answer")).collect();
        assert_eq!(log, ["answer 1: true", "answer 2: true", "answer 3: null"]);
        assert!(matches!(outcome(Verb::Compress, 2, &s, Some(status), "a"), Outcome::Silent));
        drop(s);
        // (all ended: waiting again, or stopping, does nothing)
        job.stop();
        assert!(job.stopping());
        assert!(job.wait().is_some());
    }

    /// A job given up before its `run`: its input closed ends it.
    #[test]
    fn session_ends_with_its_input() {
        if std::env::var_os(STAND_IN).is_some() {
            return;
        }
        let job = RunningJob::spawn(Verb::Compress, stand_in(), 1).unwrap();
        // (the stand-in fails, its input closed before a run: so did it end)
        assert!(job.wait().is_some_and(|st| !st.success()));
        assert!(job.ipc.state.lock().unwrap().eof);
    }

    #[test]
    fn not_started() {
        let cmd = Command::new(std::env::temp_dir().join("aqr-ipc-no-such-program"));
        let e = RunningJob::spawn(Verb::Test, cmd, 1).err().unwrap();
        assert!(e.contains("aqr-ipc-no-such-program"), "{e}");
    }
}
