//! The opening of an RFB (VNC) connection as the web bridge speaks it
//! (RFC 6143, sections 7.1 and 7.2). Towards the VNC server the bridge is
//! the client and answers its VNC-authentication challenge with the
//! desktop's password; towards the viewer it is the server and offers no
//! authentication, because the viewer reached it through a signed URL,
//! which is the credential. After both openings the bytes are relayed
//! unchanged.

use std::time::Duration;

use des::Des;
use des::cipher::{Block, BlockCipherEncrypt, KeyInit};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

/// The protocol version both sides are offered.
const VERSION_3_8: &[u8; 12] = b"RFB 003.008\n";

/// Security type "None".
const SECURITY_NONE: u8 = 1;

/// Security type "VNC Authentication".
const SECURITY_VNC: u8 = 2;

/// How long each opening may take.
const OPENING_TIMEOUT: Duration = Duration::from_secs(15);

/// The longest reason string read from a server that refuses.
const MAX_REASON: u32 = 4096;

/// Why an opening failed. Never holds the password or bytes of the
/// challenge.
#[derive(Debug)]
pub struct RfbError(pub String);

impl std::fmt::Display for RfbError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl From<std::io::Error> for RfbError {
    fn from(e: std::io::Error) -> Self {
        Self(e.to_string())
    }
}

fn fail<T>(why: impl Into<String>) -> Result<T, RfbError> {
    Err(RfbError(why.into()))
}

/// Opens both sides, then relays bytes until either side ends.
pub async fn relay<V, S>(viewer: &mut V, server: &mut S, password: &[u8]) -> Result<(), RfbError>
where
    V: AsyncRead + AsyncWrite + Unpin,
    S: AsyncRead + AsyncWrite + Unpin,
{
    tokio::time::timeout(OPENING_TIMEOUT, authenticate(server, password))
        .await
        .map_err(|_| RfbError("the VNC server did not finish its opening".into()))??;
    tokio::time::timeout(OPENING_TIMEOUT, accept_viewer(viewer))
        .await
        .map_err(|_| RfbError("the viewer did not finish its opening".into()))??;
    // From here on (ClientInit, ServerInit and every message) the bytes
    // pass unchanged. Input from a viewer is accepted or ignored by the
    // VNC server itself, by who holds control.
    tokio::io::copy_bidirectional(viewer, server).await?;
    Ok(())
}

/// The client side of the opening, with the VNC server: version 3.8 and
/// VNC authentication with `password`.
pub async fn authenticate<S>(server: &mut S, password: &[u8]) -> Result<(), RfbError>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    let mut version = [0u8; 12];
    server.read_exact(&mut version).await?;
    match parse_version(&version) {
        Some(minor) if minor >= 8 => {}
        Some(_) => return fail("the VNC server speaks a protocol older than 3.8"),
        None => return fail("the VNC server did not send an RFB version"),
    }
    server.write_all(VERSION_3_8).await?;
    let count = server.read_u8().await?;
    if count == 0 {
        let reason = read_reason(server).await?;
        return fail(format!("the VNC server refused the connection: {reason}"));
    }
    let mut types = vec![0u8; usize::from(count)];
    server.read_exact(&mut types).await?;
    if !types.contains(&SECURITY_VNC) {
        return fail("the VNC server does not offer VNC authentication");
    }
    server.write_all(&[SECURITY_VNC]).await?;
    let mut challenge = [0u8; 16];
    server.read_exact(&mut challenge).await?;
    server.write_all(&vnc_auth_response(password, &challenge)).await?;
    if server.read_u32().await? != 0 {
        let reason = read_reason(server).await.unwrap_or_default();
        return fail(format!("the VNC server refused the password: {reason}"));
    }
    Ok(())
}

/// The server side of the opening, with a viewer: the viewer's version
/// (3.3, 3.7 or 3.8) and security type "None".
pub async fn accept_viewer<V>(viewer: &mut V) -> Result<(), RfbError>
where
    V: AsyncRead + AsyncWrite + Unpin,
{
    viewer.write_all(VERSION_3_8).await?;
    let mut version = [0u8; 12];
    viewer.read_exact(&mut version).await?;
    let Some(minor) = parse_version(&version) else {
        return fail("the viewer did not send an RFB version");
    };
    if minor < 7 {
        // 3.3: the server names the security type.
        viewer.write_all(&u32::from(SECURITY_NONE).to_be_bytes()).await?;
        return Ok(());
    }
    viewer.write_all(&[1, SECURITY_NONE]).await?;
    let chosen = viewer.read_u8().await?;
    if chosen != SECURITY_NONE {
        if minor >= 8 {
            let reason = b"only security type None is offered";
            viewer.write_all(&1u32.to_be_bytes()).await?;
            viewer
                .write_all(&u32::try_from(reason.len()).unwrap_or(0).to_be_bytes())
                .await?;
            viewer.write_all(reason).await?;
        }
        return fail(format!("the viewer chose security type {chosen}"));
    }
    if minor >= 8 {
        // 3.7 sends no result for "None"; 3.8 does.
        viewer.write_all(&0u32.to_be_bytes()).await?;
    }
    Ok(())
}

/// The minor version of a `RFB 003.00x\n` message, as RFC 6143 section
/// 7.1.1 says to read it: 3.7 is 7, anything from 3.8 up is 8 (some
/// viewers send 3.889), every other minor is 3.3. `None` for something
/// that is not a version message or not major version 3.
fn parse_version(message: &[u8; 12]) -> Option<u32> {
    let text = std::str::from_utf8(message).ok()?;
    let rest = text.strip_prefix("RFB ")?.strip_suffix('\n')?;
    let (major, minor) = rest.split_once('.')?;
    if major.len() != 3 || minor.len() != 3 || !major.bytes().chain(minor.bytes()).all(|b| b.is_ascii_digit())
    {
        return None;
    }
    if major.parse::<u32>().ok()? != 3 {
        return None;
    }
    Some(match minor.parse::<u32>().ok()? {
        7 => 7,
        m if m >= 8 => 8,
        _ => 3,
    })
}

/// A reason string: a 32-bit length, then that many bytes.
async fn read_reason<S: AsyncRead + Unpin>(server: &mut S) -> Result<String, RfbError> {
    let len = server.read_u32().await?.min(MAX_REASON);
    let mut text = vec![0u8; len as usize];
    server.read_exact(&mut text).await?;
    Ok(String::from_utf8_lossy(&text).into_owned())
}

/// The answer to a VNC-authentication challenge: the challenge encrypted
/// with DES under the password (its first eight bytes, zero-padded), each
/// key byte with its bits reversed, as every VNC implementation does it.
pub fn vnc_auth_response(password: &[u8], challenge: &[u8; 16]) -> [u8; 16] {
    let mut key = [0u8; 8];
    for (k, p) in key.iter_mut().zip(password) {
        *k = p.reverse_bits();
    }
    let cipher = Des::new(&key.into());
    let mut out = [0u8; 16];
    for (half, chunk) in out.chunks_exact_mut(8).zip(challenge.chunks_exact(8)) {
        let mut block: Block<Des> = <[u8; 8]>::try_from(chunk).unwrap_or_default().into();
        cipher.encrypt_block(&mut block);
        half.copy_from_slice(&block);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Checked against `openssl enc -des-ecb` with the bit-reversed key.
    #[test]
    fn the_challenge_answer_matches_a_known_value() {
        let challenge: [u8; 16] = std::array::from_fn(|i| i as u8);
        let answer = vnc_auth_response(b"nanode12", &challenge);
        assert_eq!(hex::encode(answer), "260e3017f839b514128077ffad7c47ff");
        // Only the first eight bytes count.
        assert_eq!(vnc_auth_response(b"nanode12-and-more", &challenge), answer);
    }

    #[test]
    fn versions_are_read_as_the_rfc_says() {
        assert_eq!(parse_version(b"RFB 003.008\n"), Some(8));
        assert_eq!(parse_version(b"RFB 003.889\n"), Some(8));
        assert_eq!(parse_version(b"RFB 003.007\n"), Some(7));
        assert_eq!(parse_version(b"RFB 003.003\n"), Some(3));
        assert_eq!(parse_version(b"RFB 003.005\n"), Some(3));
        assert_eq!(parse_version(b"RFB 004.000\n"), None);
        assert_eq!(parse_version(b"GET / HTTP1\n"), None);
    }

    /// A fake VNC server that checks the answer to its challenge.
    async fn fake_server(mut s: tokio::io::DuplexStream, password: &'static [u8]) -> bool {
        s.write_all(b"RFB 003.008\n").await.unwrap();
        let mut v = [0u8; 12];
        s.read_exact(&mut v).await.unwrap();
        assert_eq!(&v, b"RFB 003.008\n");
        s.write_all(&[2, 16, SECURITY_VNC]).await.unwrap();
        assert_eq!(s.read_u8().await.unwrap(), SECURITY_VNC);
        let challenge = [7u8; 16];
        s.write_all(&challenge).await.unwrap();
        let mut answer = [0u8; 16];
        s.read_exact(&mut answer).await.unwrap();
        let ok = answer == vnc_auth_response(password, &challenge);
        s.write_all(&u32::from(!ok).to_be_bytes()).await.unwrap();
        if !ok {
            s.write_all(&4u32.to_be_bytes()).await.unwrap();
            s.write_all(b"nope").await.unwrap();
        }
        ok
    }

    #[tokio::test]
    async fn the_bridge_authenticates_with_the_password() {
        let (mut ours, theirs) = tokio::io::duplex(1024);
        let server = tokio::spawn(fake_server(theirs, b"pw-1"));
        authenticate(&mut ours, b"pw-1").await.expect("authenticated");
        assert!(server.await.unwrap());

        let (mut ours, theirs) = tokio::io::duplex(1024);
        let server = tokio::spawn(fake_server(theirs, b"pw-1"));
        let refused = authenticate(&mut ours, b"pw-2").await.unwrap_err();
        assert!(refused.0.contains("refused the password"), "{refused}");
        assert!(!server.await.unwrap());
    }

    /// A viewer of each version gets security type None.
    #[tokio::test]
    async fn viewers_of_each_version_get_no_authentication() {
        for (version, expect) in [
            (&b"RFB 003.008\n"[..], &[1u8, 1, 0, 0, 0, 0][..]),
            (&b"RFB 003.007\n"[..], &[1u8, 1][..]),
            (&b"RFB 003.003\n"[..], &[0u8, 0, 0, 1][..]),
        ] {
            let (mut bridge, mut viewer) = tokio::io::duplex(1024);
            let accept = tokio::spawn(async move { accept_viewer(&mut bridge).await.map(|()| bridge) });
            let mut greeting = [0u8; 12];
            viewer.read_exact(&mut greeting).await.unwrap();
            assert_eq!(&greeting, VERSION_3_8);
            viewer.write_all(version).await.unwrap();
            let mut got = vec![0u8; expect.len()];
            if version != b"RFB 003.003\n" {
                viewer.read_exact(&mut got[..2]).await.unwrap();
                viewer.write_all(&[SECURITY_NONE]).await.unwrap();
                viewer.read_exact(&mut got[2..]).await.unwrap();
            } else {
                viewer.read_exact(&mut got).await.unwrap();
            }
            assert_eq!(got, expect, "{}", String::from_utf8_lossy(version));
            accept.await.unwrap().expect("accepted");
        }
    }

    /// After both openings the bytes pass through unchanged, both ways.
    #[tokio::test]
    async fn after_the_openings_bytes_pass_unchanged() {
        let (mut bridge_viewer, mut viewer) = tokio::io::duplex(1024);
        let (mut bridge_server, theirs) = tokio::io::duplex(1024);
        let server = tokio::spawn(async move {
            let mut s = theirs;
            // The fake server's opening, then a ServerInit-like reply.
            s.write_all(b"RFB 003.008\n").await.unwrap();
            let mut v = [0u8; 12];
            s.read_exact(&mut v).await.unwrap();
            s.write_all(&[1, SECURITY_VNC]).await.unwrap();
            s.read_u8().await.unwrap();
            s.write_all(&[0u8; 16]).await.unwrap();
            let mut answer = [0u8; 16];
            s.read_exact(&mut answer).await.unwrap();
            s.write_all(&0u32.to_be_bytes()).await.unwrap();
            let shared = s.read_u8().await.unwrap();
            s.write_all(b"server-init").await.unwrap();
            shared
        });
        let relay = tokio::spawn(async move { relay(&mut bridge_viewer, &mut bridge_server, b"x").await });
        let mut greeting = [0u8; 12];
        viewer.read_exact(&mut greeting).await.unwrap();
        viewer.write_all(b"RFB 003.008\n").await.unwrap();
        let mut types = [0u8; 2];
        viewer.read_exact(&mut types).await.unwrap();
        viewer.write_all(&[SECURITY_NONE]).await.unwrap();
        assert_eq!(viewer.read_u32().await.unwrap(), 0);
        viewer.write_all(&[1]).await.unwrap();
        let mut init = [0u8; 11];
        viewer.read_exact(&mut init).await.unwrap();
        assert_eq!(&init, b"server-init");
        assert_eq!(server.await.unwrap(), 1);
        drop(viewer);
        let _ = relay.await.unwrap();
    }
}
