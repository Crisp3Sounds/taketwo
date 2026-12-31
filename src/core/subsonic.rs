//! Minimal OpenSubsonic API client: token auth (salt + MD5), endpoint builders and ping.

use md5::{Digest, Md5};

pub fn md5_hex(input: &str) -> String {
    let mut hasher = Md5::new();
    hasher.update(input.as_bytes());
    format!("{:x}", hasher.finalize())
}

fn encode(s: &str) -> String {
    let mut out = String::new();
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

#[derive(Debug, Clone)]
pub struct SubsonicClient {
    pub base_url: String,
    pub user: String,
    password: String,
    salt: String,
}

impl SubsonicClient {
    pub fn new(base_url: &str, user: &str, password: &str) -> Self {
        Self {
            base_url: base_url.trim().trim_end_matches('/').to_string(),
            user: user.trim().to_string(),
            password: password.to_string(),
            salt: format!(
                "{:x}",
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|d| d.as_nanos())
                    .unwrap_or(0)
            ),
        }
    }

    pub fn with_salt(base_url: &str, user: &str, password: &str, salt: &str) -> Self {
        Self {
            base_url: base_url.trim().trim_end_matches('/').to_string(),
            user: user.trim().to_string(),
            password: password.to_string(),
            salt: salt.to_string(),
        }
    }

    pub fn token(&self) -> String {
        md5_hex(&format!("{}{}", self.password, self.salt))
    }

    /// Builds a full OpenSubsonic REST URL (JSON responses).
    pub fn endpoint(&self, method: &str, params: &[(&str, &str)]) -> String {
        let mut url = format!(
            "{}/rest/{}?u={}&t={}&s={}&v=1.16.1&c=Taketwo&f=json",
            self.base_url,
            method,
            encode(&self.user),
            self.token(),
            encode(&self.salt)
        );
        for (k, v) in params {
            url.push('&');
            url.push_str(k);
            url.push('=');
            url.push_str(&encode(v));
        }
        url
    }

    pub fn ping_url(&self) -> String {
        self.endpoint("ping", &[])
    }

    pub fn search_url(&self, query: &str) -> String {
        self.endpoint(
            "search3",
            &[
                ("query", query),
                ("songCount", "25"),
                ("albumCount", "10"),
                ("artistCount", "10"),
            ],
        )
    }

    pub fn stream_url(&self, song_id: &str) -> String {
        self.endpoint("stream", &[("id", song_id)])
    }

    pub fn agent() -> ureq::Agent {
        let builder = ureq::AgentBuilder::new()
            .timeout_connect(std::time::Duration::from_secs(8))
            .timeout_read(std::time::Duration::from_secs(15))
            .user_agent("Taketwo/1.4");
        let builder = match ureq::native_tls::TlsConnector::new() {
            Ok(tls) => builder.tls_connector(std::sync::Arc::new(tls)),
            Err(_) => builder,
        };
        builder.build()
    }

    /// Calls `/rest/ping` and returns Ok when the server accepts the credentials.
    pub fn ping(&self) -> Result<(), String> {
        let resp = Self::agent()
            .get(&self.ping_url())
            .call()
            .map_err(|e| match e {
                ureq::Error::Status(code, _) => format!("server returned HTTP {code}"),
                other => other.to_string(),
            })?;
        let body = resp.into_string().map_err(|e| e.to_string())?;
        let root: serde_json::Value =
            serde_json::from_str(&body).map_err(|_| "server did not return JSON".to_string())?;
        let sub = root
            .get("subsonic-response")
            .ok_or("not an OpenSubsonic response")?;
        if sub.get("status").and_then(|s| s.as_str()) == Some("ok") {
            Ok(())
        } else {
            let msg = sub
                .get("error")
                .and_then(|e| e.get("message"))
                .and_then(|m| m.as_str())
                .unwrap_or("authentication failed");
            Err(msg.to_string())
        }
    }

    /// Searches songs and returns `(id, title, artist)` tuples.
    pub fn search_songs(&self, query: &str) -> Result<Vec<(String, String, String)>, String> {
        let resp = Self::agent()
            .get(&self.search_url(query))
            .call()
            .map_err(|e| match e {
                ureq::Error::Status(code, _) => format!("server returned HTTP {code}"),
                other => other.to_string(),
            })?;
        let body = resp.into_string().map_err(|e| e.to_string())?;
        let root: serde_json::Value =
            serde_json::from_str(&body).map_err(|_| "server did not return JSON".to_string())?;
        let songs = root
            .pointer("/subsonic-response/searchResult3/song")
            .and_then(|s| s.as_array())
            .cloned()
            .unwrap_or_default();
        Ok(songs
            .iter()
            .filter_map(|s| {
                let id = s.get("id")?.as_str()?.to_string();
                let title = s
                    .get("title")
                    .and_then(|v| v.as_str())
                    .unwrap_or("Unknown title")
                    .to_string();
                let artist = s
                    .get("artist")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                Some((id, title, artist))
            })
            .collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn md5_matches_known_vectors() {
        assert_eq!(md5_hex("abc"), "900150983cd24fb0d6963f7d28e17f72");
        assert_eq!(md5_hex(""), "d41d8cd98f00b204e9800998ecf8427e");
    }

    #[test]
    fn builds_signed_urls() {
        let c = SubsonicClient::with_salt("https://music.example/", "gavin", "secret", "salt1");
        let url = c.ping_url();
        assert!(url.starts_with("https://music.example/rest/ping?u=gavin&t="));
        assert!(url.contains(&format!("&s=salt1&v=1.16.1&c=Taketwo&f=json")));
        assert_eq!(c.token(), md5_hex("secretsalt1"));
        let s = c.search_url("daft punk");
        assert!(s.contains("/rest/search3?"));
        assert!(s.contains("query=daft%20punk"));
        assert!(s.contains("songCount=25"));
        assert!(c.stream_url("song 1").contains("id=song%201"));
    }
}
