//! The files behind agent access: its log and the token file that lets a program in. The disk
//! they are on can hang for minutes, so one thread of its own does all of this in the order
//! asked, and the window never waits for it.

use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver, Sender};
#[cfg(test)]
use std::sync::Condvar;
use std::sync::{Arc, Mutex};

use super::agent::{open_log, AgentLog};
use crate::mcp::{Host, McpServer};

/// How starting agent access went, or what to tell the user.
pub(super) type Started = Result<McpServer, String>;

/// What starting agent access takes.
pub(super) struct Start {
    pub(super) log: PathBuf,
    pub(super) token: PathBuf,
    /// The first line to go in the log.
    pub(super) first: String,
    pub(super) host: Arc<dyn Host>,
    /// Called once there is an answer.
    pub(super) wake: Box<dyn Fn() + Send>,
}

enum Job {
    RemoveToken(PathBuf),
    Start(Start, Sender<Started>),
    /// Ends a server, or one that may still be starting. Either removes its token file.
    End(Option<McpServer>, Option<Receiver<Started>>),
    /// A line for the log, and who waits for it to be there.
    Line(String, Option<Sender<()>>),
    CloseLog,
    /// Answers once everything asked for before it is done.
    Flush(Sender<()>),
}

#[derive(Default)]
pub(super) struct AgentFiles {
    /// Every call an agent makes, reads included, one JSON object per line. Only added to.
    /// The window never takes this lock: it is held while the disk is written.
    pub(super) log: Arc<Mutex<Option<AgentLog>>>,
    jobs: Mutex<Option<Sender<Job>>>,
    /// Tests look right after they act, so everything is done at once unless a test turns
    /// this on.
    #[cfg(test)]
    pub(super) in_background: std::sync::atomic::AtomicBool,
    /// While true, the thread touches no file.
    #[cfg(test)]
    pub(super) stalled: Arc<(Mutex<bool>, Condvar)>,
}

impl AgentFiles {
    pub(super) fn remove_token(&self, file: PathBuf) {
        self.ask(Job::RemoveToken(file));
    }

    /// Opens the log, writes its first line and starts the server, which writes the token
    /// file. The answer never comes if there is no thread to do it.
    pub(super) fn start(&self, start: Start) -> Receiver<Started> {
        let (reply, answer) = mpsc::channel();
        self.ask(Job::Start(start, reply));
        answer
    }

    pub(super) fn end(&self, server: Option<McpServer>, starting: Option<Receiver<Started>>) {
        if let Some(server) = &server {
            // Stopping does not wait for the file.
            server.stop();
        }
        self.ask(Job::End(server, starting));
    }

    pub(super) fn close_log(&self) {
        self.ask(Job::CloseLog);
    }

    /// Adds a line to the log without waiting for the disk.
    pub(super) fn add_line(&self, line: String) {
        self.ask(Job::Line(line, None));
    }

    /// Adds a line to the log and waits until it is written. Never for the window's thread.
    pub(super) fn add_line_and_wait(&self, line: String) {
        let (written, wait) = mpsc::channel();
        self.ask(Job::Line(line, Some(written)));
        let _ = wait.recv();
    }

    /// Answers once everything asked for so far is done.
    pub(super) fn flushed(&self) -> Receiver<()> {
        let (done, wait) = mpsc::channel();
        self.ask(Job::Flush(done));
        wait
    }

    fn ask(&self, job: Job) {
        #[cfg(test)]
        if !self.in_background.load(std::sync::atomic::Ordering::SeqCst) {
            run(&self.log, job);
            return;
        }
        let mut jobs = self.jobs.lock().unwrap();
        if jobs.is_none() {
            *jobs = self.start_thread();
        }
        if let Some(jobs) = jobs.as_ref() {
            let _ = jobs.send(job);
        }
    }

    fn start_thread(&self) -> Option<Sender<Job>> {
        let (jobs, asked) = mpsc::channel::<Job>();
        let log = self.log.clone();
        #[cfg(test)]
        let stalled = self.stalled.clone();
        std::thread::Builder::new()
            .name("agent files".into())
            .spawn(move || {
                for job in asked {
                    #[cfg(test)]
                    drop(
                        stalled
                            .1
                            .wait_while(stalled.0.lock().unwrap(), |stalled| *stalled)
                            .unwrap(),
                    );
                    run(&log, job);
                }
            })
            .ok()?;
        Some(jobs)
    }
}

fn run(log: &Mutex<Option<AgentLog>>, job: Job) {
    match job {
        Job::RemoveToken(file) => {
            let _ = std::fs::remove_file(file);
        }
        Job::Start(start, reply) => {
            // Dropping a server nobody waits for any more ends it.
            let _ = reply.send(begin(log, &start));
            (start.wake)();
        }
        Job::End(server, starting) => {
            drop(server);
            drop(starting);
        }
        Job::Line(line, written) => {
            write(log, &line);
            if let Some(written) = written {
                let _ = written.send(());
            }
        }
        Job::CloseLog => *log.lock().unwrap() = None,
        Job::Flush(done) => {
            let _ = done.send(());
        }
    }
}

fn begin(log: &Mutex<Option<AgentLog>>, start: &Start) -> Started {
    // Agent access without its record is not offered.
    let opened = open_log(&start.log)
        .map_err(|e| format!("Could not open the agent log, so agent access stays off: {e}"))?;
    *log.lock().unwrap() = Some(opened);
    write(log, &start.first);
    McpServer::start(&start.token, start.host.clone()).map_err(|e| {
        *log.lock().unwrap() = None;
        format!("Could not start agent access: {e}")
    })
}

fn write(log: &Mutex<Option<AgentLog>>, line: &str) {
    let mut log = log.lock().unwrap();
    if let Some(open) = log.as_mut() {
        // A log that cannot be written stops, rather than failing every call.
        if open.write(line).is_err() {
            *log = None;
        }
    }
}
