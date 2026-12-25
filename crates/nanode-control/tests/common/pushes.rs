//! A push sender that sends nothing.

use std::sync::Mutex;

use nanode_control::Core;
use uuid::Uuid;

/// A push sender that sends nothing and records, for each committed event
/// that calls for a push ([`nanode_control::push::kind_of`]), its thread,
/// type and push kind.
#[derive(Debug, Default)]
pub struct PushLog(Mutex<Vec<(Uuid, String, &'static str)>>);

impl PushLog {
    pub fn pushes(&self) -> Vec<(Uuid, String, &'static str)> {
        self.0.lock().unwrap().clone()
    }
}

impl nanode_control::push::Pusher for PushLog {
    fn committed(&self, _core: &Core, _user_id: Uuid, events: &[nanode_proto::Event]) {
        let mut log = self.0.lock().unwrap();
        for e in events {
            if let Some(kind) = nanode_control::push::kind_of(e) {
                log.push((e.thread_id, e.event_type.clone(), kind.as_str()));
            }
        }
    }
}
