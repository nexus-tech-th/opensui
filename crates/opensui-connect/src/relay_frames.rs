use bytes::Bytes;
use serde::{Deserialize, Serialize};

use crate::error::{ConnectError, ConnectResult};

pub const RELAY_FRAME_VERSION: u8 = 1;
pub const MAX_RELAY_FRAME_BYTES: usize = 1024 * 1024;
pub const DEFAULT_MAX_CHUNK_BYTES: u32 = 64 * 1024;
const MAX_STRING_BYTES: usize = 1024;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RelayFrame {
    Open {
        v: u8,
        mailbox_id: String,
        stream_id: u64,
        client_instance_id: String,
        pairing_session_id: Option<String>,
        max_chunk_bytes: u32,
    },
    OpenAck {
        stream_id: u64,
        accepted: bool,
        error: Option<RelayErrorCode>,
    },
    Data {
        stream_id: u64,
        payload: Bytes,
    },
    Credit {
        stream_id: u64,
        bytes: u32,
    },
    Close {
        stream_id: u64,
        reason: RelayCloseReason,
    },
    Ping {
        nonce: u64,
    },
    Pong {
        nonce: u64,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum RelayErrorCode {
    NoSuchMailbox,
    MailboxUnavailable,
    StreamExists,
    FlowControlViolation,
    RateLimited,
    ProtocolError,
    Closed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum RelayCloseReason {
    Normal,
    ProtocolError,
    Replaced,
    Timeout,
    RateLimited,
}

impl RelayErrorCode {
    fn to_u8(self) -> u8 {
        match self {
            Self::NoSuchMailbox => 1,
            Self::MailboxUnavailable => 2,
            Self::StreamExists => 3,
            Self::FlowControlViolation => 4,
            Self::RateLimited => 5,
            Self::ProtocolError => 6,
            Self::Closed => 7,
        }
    }

    fn from_u8(value: u8) -> ConnectResult<Self> {
        match value {
            1 => Ok(Self::NoSuchMailbox),
            2 => Ok(Self::MailboxUnavailable),
            3 => Ok(Self::StreamExists),
            4 => Ok(Self::FlowControlViolation),
            5 => Ok(Self::RateLimited),
            6 => Ok(Self::ProtocolError),
            7 => Ok(Self::Closed),
            _ => Err(ConnectError::InvalidInput(
                "unknown relay error code".to_string(),
            )),
        }
    }
}

impl RelayCloseReason {
    fn to_u8(self) -> u8 {
        match self {
            Self::Normal => 1,
            Self::ProtocolError => 2,
            Self::Replaced => 3,
            Self::Timeout => 4,
            Self::RateLimited => 5,
        }
    }

    fn from_u8(value: u8) -> ConnectResult<Self> {
        match value {
            1 => Ok(Self::Normal),
            2 => Ok(Self::ProtocolError),
            3 => Ok(Self::Replaced),
            4 => Ok(Self::Timeout),
            5 => Ok(Self::RateLimited),
            _ => Err(ConnectError::InvalidInput(
                "unknown relay close reason".to_string(),
            )),
        }
    }
}

impl RelayFrame {
    /// Encode one length-delimited WebSocket binary payload. WebSocket preserves
    /// message boundaries; these explicit lengths make the codec reusable over TCP.
    pub fn encode(&self) -> ConnectResult<Vec<u8>> {
        let mut out = Vec::with_capacity(256);
        match self {
            Self::Open {
                v,
                mailbox_id,
                stream_id,
                client_instance_id,
                pairing_session_id,
                max_chunk_bytes,
            } => {
                out.push(0x01);
                out.push(*v);
                put_string(&mut out, mailbox_id)?;
                out.extend_from_slice(&stream_id.to_be_bytes());
                put_string(&mut out, client_instance_id)?;
                match pairing_session_id {
                    Some(value) => {
                        out.push(1);
                        put_string(&mut out, value)?;
                    }
                    None => out.push(0),
                }
                out.extend_from_slice(&max_chunk_bytes.to_be_bytes());
            }
            Self::OpenAck {
                stream_id,
                accepted,
                error,
            } => {
                out.push(0x02);
                out.extend_from_slice(&stream_id.to_be_bytes());
                out.push(u8::from(*accepted));
                match error {
                    Some(code) => out.push(code.to_u8()),
                    None => out.push(0),
                }
            }
            Self::Data { stream_id, payload } => {
                if payload.len() > MAX_RELAY_FRAME_BYTES {
                    return Err(ConnectError::InvalidInput(
                        "relay data payload exceeds maximum".to_string(),
                    ));
                }
                out.push(0x03);
                out.extend_from_slice(&stream_id.to_be_bytes());
                out.extend_from_slice(&(payload.len() as u32).to_be_bytes());
                out.extend_from_slice(payload);
            }
            Self::Credit { stream_id, bytes } => {
                out.push(0x04);
                out.extend_from_slice(&stream_id.to_be_bytes());
                out.extend_from_slice(&bytes.to_be_bytes());
            }
            Self::Close { stream_id, reason } => {
                out.push(0x05);
                out.extend_from_slice(&stream_id.to_be_bytes());
                out.push(reason.to_u8());
            }
            Self::Ping { nonce } => {
                out.push(0x06);
                out.extend_from_slice(&nonce.to_be_bytes());
            }
            Self::Pong { nonce } => {
                out.push(0x07);
                out.extend_from_slice(&nonce.to_be_bytes());
            }
        }
        if out.len() > MAX_RELAY_FRAME_BYTES {
            return Err(ConnectError::InvalidInput(
                "relay frame exceeds maximum".to_string(),
            ));
        }
        Ok(out)
    }

    pub fn decode(input: &[u8]) -> ConnectResult<Self> {
        if input.is_empty() || input.len() > MAX_RELAY_FRAME_BYTES {
            return Err(ConnectError::InvalidInput(
                "invalid relay frame size".to_string(),
            ));
        }
        let mut cursor = Cursor::new(input);
        let tag = cursor.u8()?;
        match tag {
            0x01 => {
                let v = cursor.u8()?;
                if v != RELAY_FRAME_VERSION {
                    return Err(ConnectError::InvalidInput(
                        "unsupported relay frame version".to_string(),
                    ));
                }
                let mailbox_id = cursor.string()?;
                let stream_id = cursor.u64()?;
                let client_instance_id = cursor.string()?;
                let has_pairing = cursor.u8()?;
                let pairing_session_id = match has_pairing {
                    0 => None,
                    1 => Some(cursor.string()?),
                    _ => {
                        return Err(ConnectError::InvalidInput(
                            "invalid pairing-session presence byte".to_string(),
                        ))
                    }
                };
                let max_chunk_bytes = cursor.u32()?;
                cursor.finish()?;
                Ok(Self::Open {
                    v,
                    mailbox_id,
                    stream_id,
                    client_instance_id,
                    pairing_session_id,
                    max_chunk_bytes,
                })
            }
            0x02 => {
                let stream_id = cursor.u64()?;
                let accepted = match cursor.u8()? {
                    0 => false,
                    1 => true,
                    _ => {
                        return Err(ConnectError::InvalidInput(
                            "invalid open-ack acceptance byte".to_string(),
                        ))
                    }
                };
                let error_byte = cursor.u8()?;
                let error = if error_byte == 0 {
                    None
                } else {
                    Some(RelayErrorCode::from_u8(error_byte)?)
                };
                cursor.finish()?;
                Ok(Self::OpenAck {
                    stream_id,
                    accepted,
                    error,
                })
            }
            0x03 => {
                let stream_id = cursor.u64()?;
                let len = cursor.u32()? as usize;
                let payload = cursor.bytes_exact(len)?;
                cursor.finish()?;
                Ok(Self::Data {
                    stream_id,
                    payload: Bytes::copy_from_slice(payload),
                })
            }
            0x04 => {
                let stream_id = cursor.u64()?;
                let bytes = cursor.u32()?;
                cursor.finish()?;
                Ok(Self::Credit { stream_id, bytes })
            }
            0x05 => {
                let stream_id = cursor.u64()?;
                let reason = RelayCloseReason::from_u8(cursor.u8()?)?;
                cursor.finish()?;
                Ok(Self::Close { stream_id, reason })
            }
            0x06 => {
                let nonce = cursor.u64()?;
                cursor.finish()?;
                Ok(Self::Ping { nonce })
            }
            0x07 => {
                let nonce = cursor.u64()?;
                cursor.finish()?;
                Ok(Self::Pong { nonce })
            }
            _ => Err(ConnectError::InvalidInput(
                "unknown relay frame tag".to_string(),
            )),
        }
    }
}

fn put_string(out: &mut Vec<u8>, value: &str) -> ConnectResult<()> {
    if value.len() > MAX_STRING_BYTES {
        return Err(ConnectError::InvalidInput(
            "relay frame string exceeds maximum".to_string(),
        ));
    }
    out.extend_from_slice(&(value.len() as u16).to_be_bytes());
    out.extend_from_slice(value.as_bytes());
    Ok(())
}

struct Cursor<'a> {
    input: &'a [u8],
    pos: usize,
}

impl<'a> Cursor<'a> {
    fn new(input: &'a [u8]) -> Self {
        Self { input, pos: 0 }
    }

    fn bytes_exact(&mut self, len: usize) -> ConnectResult<&'a [u8]> {
        if self.pos.checked_add(len).map(|end| end <= self.input.len()) != Some(true) {
            return Err(ConnectError::InvalidInput(
                "truncated relay frame".to_string(),
            ));
        }
        let start = self.pos;
        self.pos += len;
        Ok(&self.input[start..self.pos])
    }

    fn u8(&mut self) -> ConnectResult<u8> {
        Ok(self.bytes_exact(1)?[0])
    }

    fn u32(&mut self) -> ConnectResult<u32> {
        let bytes: [u8; 4] = self.bytes_exact(4)?.try_into().expect("length checked");
        Ok(u32::from_be_bytes(bytes))
    }

    fn u64(&mut self) -> ConnectResult<u64> {
        let bytes: [u8; 8] = self.bytes_exact(8)?.try_into().expect("length checked");
        Ok(u64::from_be_bytes(bytes))
    }

    fn string(&mut self) -> ConnectResult<String> {
        let len_bytes: [u8; 2] = self.bytes_exact(2)?.try_into().expect("length checked");
        let len = u16::from_be_bytes(len_bytes) as usize;
        if len > MAX_STRING_BYTES {
            return Err(ConnectError::InvalidInput(
                "relay frame string exceeds maximum".to_string(),
            ));
        }
        let bytes = self.bytes_exact(len)?;
        String::from_utf8(bytes.to_vec())
            .map_err(|_| ConnectError::InvalidInput("relay frame string is not UTF-8".to_string()))
    }

    fn finish(&self) -> ConnectResult<()> {
        if self.pos == self.input.len() {
            Ok(())
        } else {
            Err(ConnectError::InvalidInput(
                "relay frame has trailing bytes".to_string(),
            ))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn relay_frame_round_trips_all_control_shapes() {
        let frames = vec![
            RelayFrame::Open {
                v: 1,
                mailbox_id: "mailbox".to_string(),
                stream_id: 42,
                client_instance_id: "client".to_string(),
                pairing_session_id: Some("pair".to_string()),
                max_chunk_bytes: 64 * 1024,
            },
            RelayFrame::OpenAck {
                stream_id: 42,
                accepted: true,
                error: None,
            },
            RelayFrame::Data {
                stream_id: 42,
                payload: Bytes::from_static(b"opaque ciphertext"),
            },
            RelayFrame::Credit {
                stream_id: 42,
                bytes: 1024,
            },
            RelayFrame::Close {
                stream_id: 42,
                reason: RelayCloseReason::Normal,
            },
            RelayFrame::Ping { nonce: 7 },
            RelayFrame::Pong { nonce: 7 },
        ];
        for frame in frames {
            let encoded = frame.encode().unwrap();
            assert_eq!(RelayFrame::decode(&encoded).unwrap(), frame);
        }
    }

    #[test]
    fn decoder_fails_closed_on_truncation_and_trailing_bytes() {
        let frame = RelayFrame::Data {
            stream_id: 1,
            payload: Bytes::from_static(b"abc"),
        };
        let encoded = frame.encode().unwrap();
        assert!(RelayFrame::decode(&encoded[..encoded.len() - 1]).is_err());
        let mut trailing = encoded.clone();
        trailing.push(0);
        assert!(RelayFrame::decode(&trailing).is_err());
    }
}
