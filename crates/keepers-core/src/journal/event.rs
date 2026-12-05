//! Journal lines (`docs/ARCHITECTURE.md` §4). Keys are written in the order `v`, `seq`, `ts`,
//! `type`, then the event's own fields; `via` only when present, and the `redo` marker of a
//! redone event last. Reading is strict: a line that is valid JSON but not a valid version 1
//! event is reported as such, so the journal can be opened read-only.

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::ingest::{FrameId, ShootId};
use crate::rank::{CullSettings, Flag};

/// The journal format version this build writes.
pub const JOURNAL_VERSION: u32 = 1;

/// `app` in a `shoot` line: `"keepers <version>"`.
pub fn app_name() -> String {
    format!("keepers {}", crate::VERSION)
}

/// A colour label. Serialised in lowercase; no label is JSON `null`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Label {
    Red,
    Yellow,
    Green,
    Blue,
    Purple,
}

impl Label {
    /// The name used in JSON.
    pub fn as_str(self) -> &'static str {
        match self {
            Label::Red => "red",
            Label::Yellow => "yellow",
            Label::Green => "green",
            Label::Blue => "blue",
            Label::Purple => "purple",
        }
    }

    /// The label named `text`, if any.
    pub fn parse(text: &str) -> Option<Label> {
        [
            Label::Red,
            Label::Yellow,
            Label::Green,
            Label::Blue,
            Label::Purple,
        ]
        .into_iter()
        .find(|l| l.as_str() == text)
    }
}

/// One frame of an `accept_auto` event: its automatic flag, frozen as a user flag.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AcceptItem {
    /// The frame.
    pub frame: FrameId,
    /// Its automatic flag when accepted.
    pub flag: Flag,
}

/// The event of one journal line, without the envelope.
#[derive(Clone, Debug, PartialEq)]
pub enum EventBody {
    /// The first line of a journal: the shoot and its frames when first seen (sorted).
    Shoot {
        shoot_id: ShootId,
        app: String,
        frames: Vec<FrameId>,
    },
    /// Frames new to a known shoot (sorted).
    FramesAdded { frames: Vec<FrameId> },
    /// A user flag; `via` is informational (`second_opinion`) and never changes replay.
    Flag {
        frames: Vec<FrameId>,
        value: Flag,
        via: Option<String>,
    },
    /// Stars, 0 to 5.
    Stars { frames: Vec<FrameId>, value: u8 },
    /// A colour label, or none.
    Label {
        frames: Vec<FrameId>,
        value: Option<Label>,
    },
    /// Drops the user flag; stars and label stay.
    Reset { frames: Vec<FrameId> },
    /// Undoes the decision event with this `seq`.
    Undo { target: u64 },
    /// Freezes automatic flags as user flags.
    AcceptAuto { items: Vec<AcceptItem> },
    /// The cull settings in use from here on.
    CullSettings { settings: CullSettings },
}

impl EventBody {
    /// The `type` written for this event.
    pub fn type_name(&self) -> &'static str {
        match self {
            EventBody::Shoot { .. } => "shoot",
            EventBody::FramesAdded { .. } => "frames_added",
            EventBody::Flag { .. } => "flag",
            EventBody::Stars { .. } => "stars",
            EventBody::Label { .. } => "label",
            EventBody::Reset { .. } => "reset",
            EventBody::Undo { .. } => "undo",
            EventBody::AcceptAuto { .. } => "accept_auto",
            EventBody::CullSettings { .. } => "cull_settings",
        }
    }

    /// Whether this is a decision event (`flag`, `stars`, `label`, `reset`, `accept_auto`): the
    /// events undo and redo act on.
    pub fn is_decision(&self) -> bool {
        matches!(
            self,
            EventBody::Flag { .. }
                | EventBody::Stars { .. }
                | EventBody::Label { .. }
                | EventBody::Reset { .. }
                | EventBody::AcceptAuto { .. }
        )
    }

    /// The frames a decision event names, in its own order (none for other events).
    pub fn decision_frames(&self) -> Vec<FrameId> {
        match self {
            EventBody::Flag { frames, .. }
            | EventBody::Stars { frames, .. }
            | EventBody::Label { frames, .. }
            | EventBody::Reset { frames } => frames.clone(),
            EventBody::AcceptAuto { items } => items.iter().map(|i| i.frame.clone()).collect(),
            _ => Vec::new(),
        }
    }

    /// Whether replay would accept this event as written: stars within 0 to 5 and settings
    /// within their ranges.
    pub(crate) fn is_writable(&self) -> bool {
        match self {
            EventBody::Stars { value, .. } => *value <= 5,
            EventBody::CullSettings { settings } => settings.validate().is_ok(),
            _ => true,
        }
    }

    /// The event's own fields, in the order they are written.
    fn fields(&self) -> Map<String, Value> {
        let mut m = Map::new();
        let ids = |frames: &[FrameId]| {
            Value::from(frames.iter().map(|f| f.0.clone()).collect::<Vec<_>>())
        };
        match self {
            EventBody::Shoot {
                shoot_id,
                app,
                frames,
            } => {
                m.insert("shoot_id".into(), shoot_id.0.clone().into());
                m.insert("app".into(), app.clone().into());
                m.insert("frames".into(), ids(frames));
            }
            EventBody::FramesAdded { frames } | EventBody::Reset { frames } => {
                m.insert("frames".into(), ids(frames));
            }
            EventBody::Flag { frames, value, via } => {
                m.insert("frames".into(), ids(frames));
                m.insert("value".into(), value.as_str().into());
                if let Some(via) = via {
                    m.insert("via".into(), via.clone().into());
                }
            }
            EventBody::Stars { frames, value } => {
                m.insert("frames".into(), ids(frames));
                m.insert("value".into(), (*value).into());
            }
            EventBody::Label { frames, value } => {
                m.insert("frames".into(), ids(frames));
                m.insert(
                    "value".into(),
                    value.map_or(Value::Null, |l| l.as_str().into()),
                );
            }
            EventBody::Undo { target } => {
                m.insert("target".into(), (*target).into());
            }
            EventBody::AcceptAuto { items } => {
                let items: Vec<Value> = items
                    .iter()
                    .map(|i| serde_json::json!({"frame": i.frame.0, "flag": i.flag.as_str()}))
                    .collect();
                m.insert("items".into(), items.into());
            }
            EventBody::CullSettings { settings } => {
                m.insert(
                    "settings".into(),
                    serde_json::to_value(settings).expect("cull settings serialise"),
                );
            }
        }
        m
    }
}

/// One line: the envelope, the event and, on a redone event, the `seq` it copies.
#[derive(Clone, Debug, PartialEq)]
pub struct Line {
    pub v: u32,
    pub seq: u64,
    pub ts: String,
    pub body: EventBody,
    pub redo: Option<u64>,
}

impl Line {
    /// The line as JSON, without the trailing newline.
    pub fn to_json(&self) -> String {
        let mut m = Map::new();
        m.insert("v".into(), self.v.into());
        m.insert("seq".into(), self.seq.into());
        m.insert("ts".into(), self.ts.clone().into());
        m.insert("type".into(), self.body.type_name().into());
        m.extend(self.body.fields());
        if let Some(redo) = self.redo {
            m.insert("redo".into(), redo.into());
        }
        serde_json::to_string(&Value::Object(m)).expect("a journal line serialises")
    }

    /// Reads a JSON value as a version 1 line; `None` when it is not one (a newer version, an
    /// unknown type, a missing or mistyped field).
    pub fn from_value(value: &Value) -> Option<Line> {
        let o = value.as_object()?;
        if o.get("v")?.as_u64()? != u64::from(JOURNAL_VERSION) {
            return None;
        }
        let seq = o.get("seq")?.as_u64()?;
        let ts = o.get("ts")?.as_str()?.to_string();
        let body = body_of(o)?;
        let redo = match o.get("redo") {
            Some(r) if body.is_decision() => Some(r.as_u64()?),
            _ => None,
        };
        Some(Line {
            v: JOURNAL_VERSION,
            seq,
            ts,
            body,
            redo,
        })
    }
}

fn frames_of(o: &Map<String, Value>, key: &str) -> Option<Vec<FrameId>> {
    o.get(key)?
        .as_array()?
        .iter()
        .map(|f| f.as_str().map(|s| FrameId(s.to_string())))
        .collect()
}

fn flag_of(value: &Value) -> Option<Flag> {
    Flag::parse(value.as_str()?)
}

fn body_of(o: &Map<String, Value>) -> Option<EventBody> {
    let frames = || frames_of(o, "frames");
    Some(match o.get("type")?.as_str()? {
        "shoot" => EventBody::Shoot {
            shoot_id: ShootId(o.get("shoot_id")?.as_str()?.to_string()),
            app: o.get("app")?.as_str()?.to_string(),
            frames: frames()?,
        },
        "frames_added" => EventBody::FramesAdded { frames: frames()? },
        "flag" => EventBody::Flag {
            frames: frames()?,
            value: flag_of(o.get("value")?)?,
            via: match o.get("via") {
                None | Some(Value::Null) => None,
                Some(v) => Some(v.as_str()?.to_string()),
            },
        },
        "stars" => EventBody::Stars {
            frames: frames()?,
            value: u8::try_from(o.get("value")?.as_u64()?)
                .ok()
                .filter(|v| *v <= 5)?,
        },
        "label" => EventBody::Label {
            frames: frames()?,
            value: match o.get("value")? {
                Value::Null => None,
                v => Some(Label::parse(v.as_str()?)?),
            },
        },
        "reset" => EventBody::Reset { frames: frames()? },
        "undo" => EventBody::Undo {
            target: o.get("target")?.as_u64()?,
        },
        "accept_auto" => EventBody::AcceptAuto {
            items: o
                .get("items")?
                .as_array()?
                .iter()
                .map(|item| {
                    let item = item.as_object()?;
                    Some(AcceptItem {
                        frame: FrameId(item.get("frame")?.as_str()?.to_string()),
                        flag: flag_of(item.get("flag")?)?,
                    })
                })
                .collect::<Option<Vec<_>>>()?,
        },
        "cull_settings" => {
            let settings: CullSettings = serde_json::from_value(o.get("settings")?.clone()).ok()?;
            settings.validate().ok()?;
            EventBody::CullSettings { settings }
        }
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn line(seq: u64, body: EventBody) -> Line {
        Line {
            v: JOURNAL_VERSION,
            seq,
            ts: "2026-06-13T21:04:10.512Z".into(),
            body,
            redo: None,
        }
    }

    fn id(s: &str) -> FrameId {
        FrameId(s.into())
    }

    /// The ten lines of `docs/ARCHITECTURE.md` §4 read back and written again byte for byte
    /// (apart from the timestamp each was given).
    #[test]
    fn the_architecture_example_round_trips() {
        let lines = [
            r#"{"v":1,"seq":0,"ts":"2026-06-13T21:04:10.512Z","type":"shoot","shoot_id":"5c1f0e9a2b7d4c61a0e3f9b28d7c4e15","app":"keepers 0.1.0","frames":["0b6f3a9c1d2e4f5061728394a5b6c7d8","19a2b3c4d5e6f708192a3b4c5d6e7f80"]}"#,
            r#"{"v":1,"seq":1,"ts":"2026-06-13T21:09:44.020Z","type":"flag","frames":["0b6f3a9c1d2e4f5061728394a5b6c7d8"],"value":"pick"}"#,
            r#"{"v":1,"seq":2,"ts":"2026-06-13T21:09:45.101Z","type":"stars","frames":["0b6f3a9c1d2e4f5061728394a5b6c7d8"],"value":4}"#,
            r#"{"v":1,"seq":3,"ts":"2026-06-13T21:09:47.300Z","type":"label","frames":["19a2b3c4d5e6f708192a3b4c5d6e7f80"],"value":"green"}"#,
            r#"{"v":1,"seq":4,"ts":"2026-06-13T21:10:02.000Z","type":"undo","target":3}"#,
            r#"{"v":1,"seq":5,"ts":"2026-06-13T21:11:30.000Z","type":"cull_settings","settings":{"version":1,"mode":"keep_percent","keep_percent":25,"min_composite":0.6,"per":"scene","one_per_group":true,"reject_closed_eyes":true,"focus":"normal","reject_exposure":false,"strictness":"normal","burst_gap_s":2.0,"style":false}}"#,
            r#"{"v":1,"seq":6,"ts":"2026-06-13T21:12:00.000Z","type":"reset","frames":["0b6f3a9c1d2e4f5061728394a5b6c7d8"]}"#,
            r#"{"v":1,"seq":7,"ts":"2026-06-13T21:15:00.000Z","type":"accept_auto","items":[{"frame":"19a2b3c4d5e6f708192a3b4c5d6e7f80","flag":"reject"}]}"#,
            r#"{"v":1,"seq":8,"ts":"2026-06-14T08:00:00.000Z","type":"frames_added","frames":["2c3d4e5f60718293a4b5c6d7e8f90a1b"]}"#,
            r#"{"v":1,"seq":9,"ts":"2026-06-14T08:01:00.000Z","type":"flag","frames":["2c3d4e5f60718293a4b5c6d7e8f90a1b"],"value":"pick","via":"second_opinion"}"#,
        ];
        for text in lines {
            let value: Value = serde_json::from_str(text).unwrap();
            let line = Line::from_value(&value).unwrap_or_else(|| panic!("{text}"));
            assert_eq!(line.to_json(), text);
        }
    }

    #[test]
    fn redo_is_written_last_and_labels_may_be_null() {
        let mut l = line(
            7,
            EventBody::Label {
                frames: vec![id("a")],
                value: None,
            },
        );
        l.redo = Some(3);
        assert_eq!(
            l.to_json(),
            r#"{"v":1,"seq":7,"ts":"2026-06-13T21:04:10.512Z","type":"label","frames":["a"],"value":null,"redo":3}"#
        );
        let back = Line::from_value(&serde_json::from_str(&l.to_json()).unwrap()).unwrap();
        assert_eq!(back, l);
    }

    #[test]
    fn invalid_version_1_events_are_refused() {
        for text in [
            r#"{"v":2,"seq":1,"ts":"t","type":"reset","frames":[]}"#,
            r#"{"v":1,"seq":1,"ts":"t","type":"rating","frames":[]}"#,
            r#"{"v":1,"seq":1,"ts":"t","type":"stars","frames":["a"],"value":6}"#,
            r#"{"v":1,"seq":1,"ts":"t","type":"stars","frames":["a"]}"#,
            r#"{"v":1,"seq":1,"ts":"t","type":"flag","frames":["a"],"value":"maybe"}"#,
            r#"{"v":1,"seq":1,"ts":"t","type":"label","frames":["a"],"value":"pink"}"#,
            r#"{"v":1,"seq":"1","ts":"t","type":"reset","frames":[]}"#,
            r#"{"v":1,"seq":1,"type":"reset","frames":[]}"#,
            r#"{"v":1,"seq":1,"ts":"t","type":"reset","frames":[1]}"#,
            r#"{"v":1,"seq":1,"ts":"t","type":"cull_settings","settings":{"version":1}}"#,
            r#"[1,2]"#,
        ] {
            let value: Value = serde_json::from_str(text).unwrap();
            assert!(Line::from_value(&value).is_none(), "{text}");
        }
    }

    #[test]
    fn decision_events_and_their_frames() {
        let accept = EventBody::AcceptAuto {
            items: vec![AcceptItem {
                frame: id("b"),
                flag: Flag::Reject,
            }],
        };
        assert!(accept.is_decision());
        assert_eq!(accept.decision_frames(), [id("b")]);
        assert!(!EventBody::Undo { target: 1 }.is_decision());
        assert!(
            !EventBody::Stars {
                frames: Vec::new(),
                value: 6
            }
            .is_writable()
        );
        assert_eq!(Label::parse("purple"), Some(Label::Purple));
        assert_eq!(serde_json::to_value(Label::Green).unwrap(), "green");
        assert_eq!(app_name(), format!("keepers {}", crate::VERSION));
    }
}
