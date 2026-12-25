//! The control plane's side of terminals: frames typed and printed, and the
//! `term.*` requests.

use nanode_proto::ErrorInfo;
use nanode_proto::daemon::Response as Res;

use super::link::Out;
use super::{Cp, lock};

impl Cp {
    /// Sends a terminal input frame for `number`.
    pub fn send_input(&self, number: u32, data: &[u8]) {
        let frame = nanode_proto::daemon::DaemonFrame {
            kind: nanode_proto::frame::FrameKind::Input,
            number,
            data: data.to_vec(),
        };
        if let Some(link) = lock(&self.inner).link.clone() {
            let _ = link.send(Out::Binary(frame.encode()));
        }
    }

    /// Everything terminal number `number` got on connection `connection`.
    pub fn output_on(&self, connection: usize, number: u32) -> Vec<u8> {
        lock(&self.inner)
            .frames
            .iter()
            .filter(|(c, n, _)| *c == connection && *n == number)
            .flat_map(|(_, _, d)| d.iter().copied())
            .collect()
    }

    /// Everything terminal number `number` got on the newest connection.
    pub fn output(&self, number: u32) -> String {
        let connection = self.connections();
        String::from_utf8_lossy(&self.output_on(connection, number)).into_owned()
    }

    /// The bytes of every output frame received.
    pub fn output_bytes(&self) -> usize {
        lock(&self.inner).frames.iter().map(|(_, _, d)| d.len()).sum()
    }

    /// Waits until number `number`'s output holds `needle`; returns it.
    pub async fn wait_output(&self, number: u32, needle: &str) -> String {
        self.wait(&format!("{needle:?} on terminal number {number}"), |cp| {
            Some(cp.output(number)).filter(|o| o.contains(needle))
        })
        .await
    }

    /// `term.open`, answered.
    pub async fn term_open(
        &self,
        terminal_id: Option<&str>,
        cols: u16,
        rows: u16,
    ) -> Result<nanode_proto::daemon::TermOpenResult, ErrorInfo> {
        let id = self.request(nanode_proto::daemon::ControlCall::TermOpen(
            nanode_proto::daemon::TermOpen {
                terminal_id: terminal_id.map(str::to_owned),
                cols,
                rows,
            },
        ));
        let res = self.wait_response(id).await;
        match res.error {
            Some(e) => Err(e),
            None => Ok(serde_json::from_value(res.result.expect("a result")).expect("term.open result")),
        }
    }

    /// A `term.*` request other than `term.open`, answered.
    pub async fn term_request(&self, call: nanode_proto::daemon::ControlCall) -> Res {
        let id = self.request(call);
        self.wait_response(id).await
    }
}
