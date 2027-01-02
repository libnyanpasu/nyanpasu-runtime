use nyanpasu_ipc::api::ws::events::Event;
use tokio::sync::broadcast;

/// Events buffered per subscriber. A connection that falls further behind than
/// this is told how many it lost instead of stalling the broadcast.
const EVENT_CHANNEL_CAPACITY: usize = 256;

#[derive(Clone)]
pub struct EventHub {
    tx: broadcast::Sender<Event>,
}

impl Default for EventHub {
    fn default() -> Self {
        Self::new()
    }
}

impl EventHub {
    pub fn new() -> Self {
        Self {
            tx: broadcast::channel(EVENT_CHANNEL_CAPACITY).0,
        }
    }

    /// Fan out an event: synchronous and never awaits; only brief internal
    /// channel locking. It is unaffected by slow subscribers. `send` fails only
    /// when nobody is subscribed, which is the normal idle state, so the result
    /// is dropped.
    pub fn send(&self, event: Event) {
        let _ = self.tx.send(event);
    }

    pub fn subscribe(&self) -> broadcast::Receiver<Event> {
        self.tx.subscribe()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use nyanpasu_ipc::api::status::{CoreInfos, CoreState, CoreStateDetail};
    #[test]
    fn ws_status_frames_are_pinned() {
        let event = Event::new_core_status_changed(CoreInfos {
            instance_id: None,
            r#type: None,
            state: CoreState::Stopped(None),
            state_changed_at: 42,
            config_path: None,
            controller: None,
            health: None,
            revision: None,
            detail: Some(CoreStateDetail::Stopped { reason: None }),
        });
        let frame = simd_json::to_vec(&event).unwrap();
        assert_eq!(
            String::from_utf8(frame).unwrap(),
            concat!(
                r#"{"CoreStatusChanged":{"type":null,"state":{"Stopped":null},"#,
                r#""state_changed_at":42,"config_path":null,"#,
                r#""detail":{"Stopped":{"reason":null}}}}"#
            )
        );
    }
}
