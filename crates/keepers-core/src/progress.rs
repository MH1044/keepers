//! Progress reports from long-running stages. The CLI prints them as JSON Lines on stderr; the
//! app forwards them as events.

use serde::{Deserialize, Serialize};

/// One progress report. Serialised as `{"event":"stage","stage":"scan","total":40}`,
/// `{"event":"progress","stage":"scan","done":5,"total":40}` and `{"event":"done","stage":"scan"}`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "event", rename_all = "snake_case")]
pub enum ProgressEvent {
    /// A stage starts with `total` items to do.
    Stage {
        /// The stage name, for example `scan`.
        stage: String,
        /// How many items the stage will process.
        total: u64,
    },
    /// `done` of `total` items are processed.
    Progress {
        /// The stage name.
        stage: String,
        /// Items processed so far.
        done: u64,
        /// Items in the stage.
        total: u64,
    },
    /// The stage finished (never sent by a cancelled run).
    Done {
        /// The stage name.
        stage: String,
    },
}

/// Receives progress reports. Called on the thread doing the work, so it should return quickly.
pub trait Progress: Send + Sync {
    /// One report.
    fn report(&self, event: &ProgressEvent);
}

/// Discards every report.
#[derive(Clone, Copy, Debug, Default)]
pub struct NoProgress;

impl Progress for NoProgress {
    fn report(&self, _event: &ProgressEvent) {}
}

/// Any closure can receive progress reports.
impl<F> Progress for F
where
    F: Fn(&ProgressEvent) + Send + Sync,
{
    fn report(&self, event: &ProgressEvent) {
        self(event)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    #[test]
    fn events_serialise_as_the_spec_shows() {
        let stage = ProgressEvent::Stage {
            stage: "scan".into(),
            total: 40,
        };
        let progress = ProgressEvent::Progress {
            stage: "scan".into(),
            done: 5,
            total: 40,
        };
        let done = ProgressEvent::Done {
            stage: "scan".into(),
        };
        assert_eq!(
            serde_json::to_string(&stage).unwrap(),
            r#"{"event":"stage","stage":"scan","total":40}"#
        );
        assert_eq!(
            serde_json::to_string(&progress).unwrap(),
            r#"{"event":"progress","stage":"scan","done":5,"total":40}"#
        );
        assert_eq!(
            serde_json::to_string(&done).unwrap(),
            r#"{"event":"done","stage":"scan"}"#
        );
    }

    #[test]
    fn closures_receive_reports() {
        let seen = Mutex::new(Vec::new());
        let sink = |e: &ProgressEvent| seen.lock().unwrap().push(e.clone());
        sink.report(&ProgressEvent::Done {
            stage: "scan".into(),
        });
        NoProgress.report(&ProgressEvent::Done {
            stage: "scan".into(),
        });
        assert_eq!(seen.lock().unwrap().len(), 1);
    }
}
