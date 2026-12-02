//! The work: `aqr --ipc` run on the paths in a process of its own ([`aqr_ipc::RunningJob`]: what
//! it tells taken into a [`aqr_ipc::Job`] by threads reading it, its questions answered, stopped
//! and killed where it does not stop), which the app looks at on its timer ([`crate::app`]).

use std::path::{Path, PathBuf};
use std::sync::Arc;

pub use aqr_ipc::{Outcome, Point, RunningJob as Job, Verb, file_name, outcome};

/// Runs `aqr` on `paths` (`-P` where `encrypt`), read on threads of their own.
pub fn start(verb: Verb, paths: Vec<PathBuf>, encrypt: bool) -> Result<Arc<Job>, String> {
    Job::start(verb, aqr_ipc::command(&aqr_ipc::aqr(), verb, paths, encrypt, "aqr"))
}

/// Runs `aqr` to extract version `point` of `archive` as it was, into a folder beside it
/// ([`aqr_ipc::version_folder`]).
pub fn start_at(archive: &Path, point: &Point) -> Result<Arc<Job>, String> {
    let into = aqr_ipc::version_folder(archive, point);
    Job::start(Verb::Extract, aqr_ipc::command_at(&aqr_ipc::aqr(), archive, point, &into))
}

/// The file that Finder shows `job`'s archive at work on: the archive being written (under the
/// name `aqr` writes it, `NAME.PID.part`, renamed once it is written), what is extracted (the
/// archive until `aqr` has decided that), or the archive being tested.
pub fn shown(job: &Job) -> Option<PathBuf> {
    let s = job.ipc.state.lock().unwrap();
    let input = s.input()?;
    match (job.ipc.verb, &s.output) {
        (Verb::Compress, Some(o)) => {
            let mut name = o.file_name()?.to_owned();
            name.push(format!(".{}.part", job.pid));
            Some(o.with_file_name(name))
        }
        (Verb::Extract, Some(o)) => Some(o.clone()),
        _ => Some(input.to_path_buf()),
    }
}
