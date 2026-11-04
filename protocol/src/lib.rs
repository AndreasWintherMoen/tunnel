use serde::{Deserialize, Serialize};
use std::collections::HashMap;

/// Timeout duration for client responses (30 seconds)
pub const REQUEST_TIMEOUT_SECS: u64 = 30;

/// Messages sent from client to server
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ClientMessage {
    /// Register a subdomain
    Register { subdomain: String },
    /// Response to an HTTP request
    HttpResponse {
        request_id: String,
        status: u16,
        headers: HashMap<String, String>,
        #[serde(with = "serde_bytes_base64")]
        body: Vec<u8>,
    },
}

/// Messages sent from server to client
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ServerMessage {
    /// Registration response
    RegisterResponse {
        success: bool,
        error: Option<String>,
    },
    /// Forward an HTTP request to the client
    HttpRequest {
        request_id: String,
        method: String,
        /// Origin-form path and optional query (e.g. `/webhook?retry=1`), never an authority or URL.
        uri: String,
        headers: HashMap<String, String>,
        #[serde(with = "serde_bytes_base64")]
        body: Vec<u8>,
    },
}

/// Helper module for base64 encoding/decoding of byte arrays in JSON
mod serde_bytes_base64 {
    use base64::engine::general_purpose::STANDARD;
    use serde::{Deserialize, Deserializer, Serializer};

    pub fn serialize<S>(bytes: &[u8], serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        serializer.serialize_str(&base64_encode(bytes))
    }

    pub fn deserialize<'de, D>(deserializer: D) -> Result<Vec<u8>, D::Error>
    where
        D: Deserializer<'de>,
    {
        let s = String::deserialize(deserializer)?;
        base64_decode(&s).map_err(serde::de::Error::custom)
    }

    fn base64_encode(bytes: &[u8]) -> String {
        use std::io::Write;
        let mut buf = Vec::new();
        let mut encoder = base64::write::EncoderWriter::new(&mut buf, &STANDARD);
        encoder.write_all(bytes).unwrap();
        drop(encoder);
        String::from_utf8(buf).unwrap()
    }

    fn base64_decode(s: &str) -> Result<Vec<u8>, base64::DecodeError> {
        use base64::Engine;
        STANDARD.decode(s)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_serialize_register() {
        let msg = ClientMessage::Register {
            subdomain: "test".to_string(),
        };
        let json = serde_json::to_string(&msg).unwrap();
        assert!(json.contains("\"type\":\"register\""));
        assert!(json.contains("\"subdomain\":\"test\""));
    }

    #[test]
    fn test_serialize_http_response() {
        let msg = ClientMessage::HttpResponse {
            request_id: "123".to_string(),
            status: 200,
            headers: HashMap::new(),
            body: b"Hello".to_vec(),
        };
        let json = serde_json::to_string(&msg).unwrap();
        assert!(json.contains("\"type\":\"http_response\""));
    }

    #[test]
    fn test_roundtrip() {
        let msg = ServerMessage::HttpRequest {
            request_id: "abc".to_string(),
            method: "POST".to_string(),
            uri: "/webhook".to_string(),
            headers: HashMap::new(),
            body: b"test data".to_vec(),
        };
        let json = serde_json::to_string(&msg).unwrap();
        let deserialized: ServerMessage = serde_json::from_str(&json).unwrap();

        if let ServerMessage::HttpRequest { body, .. } = deserialized {
            assert_eq!(body, b"test data");
        } else {
            panic!("Wrong message type");
        }
    }
}
