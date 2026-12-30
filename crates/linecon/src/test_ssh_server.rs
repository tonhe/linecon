//! A small SSH-2 server for what sshd never does: it closes a session without saying how the
//! shell ended. It lets anyone in, and speaks one algorithm of each kind.

use std::io::{self, Read, Write};
use std::net::{TcpListener, TcpStream};

use ring::aead::chacha20_poly1305_openssh::{OpeningKey, SealingKey, KEY_LEN, TAG_LEN};
use ring::agreement::{agree_ephemeral, EphemeralPrivateKey, UnparsedPublicKey, X25519};
use ring::digest::{digest, SHA256};
use ring::rand::SystemRandom;
use ring::signature::{Ed25519KeyPair, KeyPair};

const VERSION: &str = "SSH-2.0-test";

const SERVICE_REQUEST: u8 = 5;
const SERVICE_ACCEPT: u8 = 6;
const KEXINIT: u8 = 20;
const NEWKEYS: u8 = 21;
const KEX_ECDH_INIT: u8 = 30;
const KEX_ECDH_REPLY: u8 = 31;
const USERAUTH_REQUEST: u8 = 50;
const USERAUTH_SUCCESS: u8 = 52;
const CHANNEL_OPEN: u8 = 90;
const CHANNEL_OPEN_CONFIRMATION: u8 = 91;
const CHANNEL_DATA: u8 = 94;
const CHANNEL_EOF: u8 = 96;
const CHANNEL_CLOSE: u8 = 97;
const CHANNEL_REQUEST: u8 = 98;
const CHANNEL_SUCCESS: u8 = 99;

/// Shows `ready`, and closes the session at the first key pressed. Returns the port.
pub fn server_that_gives_no_exit_status() -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            // The client hanging up is how every connection ends.
            let _ = serve(stream.unwrap());
        }
    });
    port
}

fn string(out: &mut Vec<u8>, bytes: &[u8]) {
    out.extend((bytes.len() as u32).to_be_bytes());
    out.extend(bytes);
}

/// A positive number, as SSH writes it.
fn mpint(out: &mut Vec<u8>, number: &[u8]) {
    let start = number.iter().position(|b| *b != 0).unwrap_or(number.len());
    let mut bytes = number[start..].to_vec();
    if bytes.first().is_some_and(|b| b & 0x80 != 0) {
        bytes.insert(0, 0);
    }
    string(out, &bytes);
}

/// Takes the string at the front.
fn take_string<'a>(from: &mut &'a [u8]) -> &'a [u8] {
    let (len, rest) = from.split_at(4);
    let (string, rest) = rest.split_at(u32::from_be_bytes(len.try_into().unwrap()) as usize);
    *from = rest;
    string
}

struct Connection {
    stream: TcpStream,
    keys: Option<(OpeningKey, SealingKey)>,
    received: u32,
    sent: u32,
}

impl Connection {
    fn send(&mut self, payload: &[u8]) -> io::Result<()> {
        // The length is not part of what has to be a multiple of 8 once it has its own key.
        let counted = if self.keys.is_some() { 1 } else { 5 };
        let pad = 4 + (8 - (counted + payload.len() + 4) % 8) % 8;
        let mut packet = ((1 + payload.len() + pad) as u32).to_be_bytes().to_vec();
        packet.push(pad as u8);
        packet.extend(payload);
        packet.extend(vec![0; pad]);
        if let Some((_, key)) = &self.keys {
            let mut tag = [0; TAG_LEN];
            key.seal_in_place(self.sent, &mut packet, &mut tag);
            packet.extend(tag);
        }
        self.sent += 1;
        self.stream.write_all(&packet)
    }

    fn receive(&mut self) -> io::Result<Vec<u8>> {
        let mut len = [0; 4];
        self.stream.read_exact(&mut len)?;
        let plain = match &self.keys {
            Some((key, _)) => key.decrypt_packet_length(self.received, len),
            None => len,
        };
        let mut packet = len.to_vec();
        packet.resize(4 + u32::from_be_bytes(plain) as usize, 0);
        self.stream.read_exact(&mut packet[4..])?;
        let body = match &self.keys {
            Some((key, _)) => {
                let mut tag = [0; TAG_LEN];
                self.stream.read_exact(&mut tag)?;
                key.open_in_place(self.received, &mut packet, &tag).unwrap()
            }
            None => &packet[4..],
        };
        self.received += 1;
        Ok(body[1..body.len() - body[0] as usize].to_vec())
    }

    /// The next message of this kind, without its number.
    fn wait_for(&mut self, kind: u8) -> io::Result<Vec<u8>> {
        loop {
            let message = self.receive()?;
            if message[0] == kind {
                return Ok(message[1..].to_vec());
            }
        }
    }

    fn agree_on_keys(&mut self, client_version: &str) -> io::Result<()> {
        let mut ours = vec![KEXINIT];
        ours.extend([0; 16]);
        // Without the strict one the client asks whether the cipher is good enough.
        let kex = "curve25519-sha256,kex-strict-s-v00@openssh.com";
        let cipher = "chacha20-poly1305@openssh.com";
        let mac = "hmac-sha2-256";
        for names in [
            kex,
            "ssh-ed25519",
            cipher,
            cipher,
            mac,
            mac,
            "none",
            "none",
            "",
            "",
        ] {
            string(&mut ours, names.as_bytes());
        }
        ours.extend([0; 5]);
        self.send(&ours)?;
        let mut theirs = vec![KEXINIT];
        theirs.extend(self.wait_for(KEXINIT)?);
        let init = self.wait_for(KEX_ECDH_INIT)?;
        let their_point = take_string(&mut init.as_slice());

        let random = SystemRandom::new();
        let secret = EphemeralPrivateKey::generate(&X25519, &random).unwrap();
        let our_point = secret.compute_public_key().unwrap();
        let their_key = UnparsedPublicKey::new(&X25519, their_point);
        let mut shared = Vec::new();
        agree_ephemeral(secret, &their_key, |k| mpint(&mut shared, k)).unwrap();

        let host_key = Ed25519KeyPair::from_seed_unchecked(&[7; 32]).unwrap();
        let mut host_blob = Vec::new();
        string(&mut host_blob, b"ssh-ed25519");
        string(&mut host_blob, host_key.public_key().as_ref());

        let mut hashed = Vec::new();
        for part in [
            client_version.as_bytes(),
            VERSION.as_bytes(),
            &theirs,
            &ours,
            &host_blob,
            their_point,
            our_point.as_ref(),
        ] {
            string(&mut hashed, part);
        }
        hashed.extend(&shared);
        let hash = digest(&SHA256, &hashed);

        let mut signature = Vec::new();
        string(&mut signature, b"ssh-ed25519");
        string(&mut signature, host_key.sign(hash.as_ref()).as_ref());
        let mut reply = vec![KEX_ECDH_REPLY];
        for part in [&host_blob, our_point.as_ref(), &signature] {
            string(&mut reply, part);
        }
        self.send(&reply)?;
        self.send(&[NEWKEYS])?;
        self.wait_for(NEWKEYS)?;

        let key = |letter: u8| -> [u8; KEY_LEN] {
            let start = [&shared, hash.as_ref()].concat();
            let first = digest(&SHA256, &[&start, &[letter][..], hash.as_ref()].concat());
            let second = digest(&SHA256, &[&start, first.as_ref()].concat());
            [first.as_ref(), second.as_ref()]
                .concat()
                .try_into()
                .unwrap()
        };
        self.keys = Some((OpeningKey::new(&key(b'C')), SealingKey::new(&key(b'D'))));
        // As the strict key exchange has it.
        (self.received, self.sent) = (0, 0);
        Ok(())
    }
}

fn serve(mut stream: TcpStream) -> io::Result<()> {
    stream.write_all(format!("{VERSION}\r\n").as_bytes())?;
    let mut version = Vec::new();
    while version.last() != Some(&b'\n') {
        let mut byte = [0];
        stream.read_exact(&mut byte)?;
        version.push(byte[0]);
    }
    let version = String::from_utf8(version).unwrap();
    let mut connection = Connection {
        stream,
        keys: None,
        received: 0,
        sent: 0,
    };
    connection.agree_on_keys(version.trim_end())?;

    connection.wait_for(SERVICE_REQUEST)?;
    let mut accept = vec![SERVICE_ACCEPT];
    string(&mut accept, b"ssh-userauth");
    connection.send(&accept)?;
    connection.wait_for(USERAUTH_REQUEST)?;
    connection.send(&[USERAUTH_SUCCESS])?;

    let open = connection.wait_for(CHANNEL_OPEN)?;
    let mut rest = open.as_slice();
    take_string(&mut rest);
    let channel: [u8; 4] = rest[..4].try_into().unwrap();
    let to_channel = |kind: u8| [&[kind][..], &channel].concat();
    let mut confirm = to_channel(CHANNEL_OPEN_CONFIRMATION);
    for number in [0u32, 1 << 20, 1 << 14] {
        confirm.extend(number.to_be_bytes());
    }
    connection.send(&confirm)?;

    loop {
        let message = connection.receive()?;
        match message[0] {
            CHANNEL_REQUEST => {
                let mut rest = &message[5..];
                let request = take_string(&mut rest);
                if rest[0] != 0 {
                    connection.send(&to_channel(CHANNEL_SUCCESS))?;
                }
                if request == b"shell" {
                    let mut ready = to_channel(CHANNEL_DATA);
                    string(&mut ready, b"ready");
                    connection.send(&ready)?;
                }
            }
            CHANNEL_DATA => {
                connection.send(&to_channel(CHANNEL_EOF))?;
                connection.send(&to_channel(CHANNEL_CLOSE))?;
            }
            _ => {}
        }
    }
}
