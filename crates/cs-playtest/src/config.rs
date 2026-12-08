//! The realm file (LCH-030's `.csrealm`, with the certificate pin) and the server configuration.

use std::fmt::Write as _;
use std::path::Path;

/// A TOML basic string, escaped (Windows paths carry backslashes).
fn quote(value: &str) -> String {
    toml::Value::String(value.to_owned()).to_string()
}

#[derive(Debug)]
pub struct RealmFile<'a> {
    pub id: &'a str,
    pub content_url: &'a str,
    /// The `cs-pack keygen` inline table of the content signing key, if this run signed the release.
    pub content_key: Option<&'a str>,
    pub pin: &'a str,
    /// The launcher's build host and its signing key's inline table.
    pub builds: Option<(&'a str, &'a str)>,
}

impl RealmFile<'_> {
    pub fn text(&self, port: u16) -> String {
        let mut text = format!(
            "id = {}\nname = \"Crescent Siege Playtest\"\ncontent_url = {}\ncontent_keys = [{}]\n\
             channel = \"live\"\ntls_pins = [{}]\n",
            quote(self.id),
            quote(self.content_url),
            self.content_key.unwrap_or_default(),
            quote(self.pin),
        );
        if let Some((url, key)) = self.builds {
            let _ = writeln!(text, "build_url = {}\nbuild_keys = [{key}]", quote(url));
        }
        let _ = write!(text, "\n[login]\nhost = \"127.0.0.1\"\nport = {port}\n");
        text
    }
}

/// How the server finds its content.
#[derive(Debug)]
pub enum Content<'a> {
    /// A release composed by this run, verified with the run's realm file.
    Composed { store: &'a Path, realm_file: &'a str },
    /// A given store, mounted in place.
    Store { store: &'a Path, realm: &'a str },
}

/// The loopback server's configuration. Login and world share one port the OS picks (NET-003).
pub fn server_toml(content: &Content<'_>) -> String {
    let path = |store: &Path| quote(&store.to_string_lossy());
    let (content, limits) = match content {
        Content::Composed { store, realm_file } => (
            format!(
                "release_dir = {}\nrealm_file = {}",
                path(store),
                quote(realm_file)
            ),
            "",
        ),
        // A package-store playtest turns LIM-013's chat rate limit and duplicate window off
        // (Q-1402), so fast or repeated short lines are delivered, as that content's chat expects.
        Content::Store { store, realm } => (
            format!(
                "path = {}\nrealm = {}\nchannel = \"live\"",
                path(store),
                quote(realm)
            ),
            "[limits]\nchat_rate = 0\nchat_duplicate_window = \"0s\"\n",
        ),
    };
    format!(
        r#"[login]
address = "127.0.0.1"
port = 0
open_registration = false
[accounts]
# ACC-005A: logging in with a new name creates that account (loopback listeners only).
auto_register = true
[world]
id = 1
name = "Playtest"
address = "127.0.0.1"
port = 0
[tls]
cert = "server.crt"
key_file = "server.key"
[content]
{content}
[storage]
path = "realm.sqlite"
[server]
shutdown_countdown = "0s"
[log]
level = "info"
# Q-1560: paused swings and their reach numbers while auto-attack waits.
filter = "cs_server::zone::npc::combat=debug"
console = true
{limits}"#
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tst_046_realm_file_carries_the_pin_keys_and_login_port() {
        let pin = "AAECAwQFBgcICQoLDA0ODxAREhMUFRYXGBkaGxwdHh8=";
        // The inline table `cs-pack keygen` prints.
        let public = cs_pack_core::SecretKey::generate().unwrap().public_key();
        let key = format!(
            "{{ id = \"{}\", key = \"{}\" }}",
            public.id(),
            base64::Engine::encode(&base64::engine::general_purpose::STANDARD, public.as_bytes())
        );
        let file = RealmFile {
            id: "playtest",
            content_url: "http://127.0.0.1:4000/content",
            content_key: Some(&key),
            pin,
            builds: Some(("http://127.0.0.1:4000/builds", &key)),
        };
        let realm = cs_pack_core::Realm::parse(file.text(43210).as_bytes(), true).unwrap();
        assert_eq!(realm.id().as_str(), "playtest");
        assert_eq!(realm.login().port.get(), 43210);
        assert_eq!(realm.tls_pins().len(), 1);
        assert_eq!(realm.tls_pins()[0][1], 1);
        assert_eq!(realm.content_keys().len(), 1);
        assert!(realm.build_host().is_some());

        let bare = RealmFile {
            content_key: None,
            builds: None,
            content_url: "http://127.0.0.1",
            ..file
        };
        let realm = cs_pack_core::Realm::parse(bare.text(1).as_bytes(), true).unwrap();
        assert!(realm.content_keys().is_empty() && realm.build_host().is_none());
    }

    #[test]
    fn tst_046_server_config_turns_on_auto_register_and_quotes_paths() {
        let store = Path::new(r"C:\Users\Player\AppData\Local\CrescentSiege\store");
        let text = server_toml(&Content::Composed {
            store,
            realm_file: "playtest.csrealm",
        });
        let config: toml::Table = text.parse().unwrap();
        assert_eq!(config["accounts"]["auto_register"].as_bool(), Some(true));
        assert_eq!(config["login"]["address"].as_str(), Some("127.0.0.1"));
        assert_eq!(config["world"]["address"].as_str(), Some("127.0.0.1"));
        assert_eq!(
            config["content"]["release_dir"].as_str(),
            Some(store.to_str().unwrap())
        );
        assert!(config.get("limits").is_none());

        let text = server_toml(&Content::Store {
            store: Path::new("/srv/store"),
            realm: "demo-realm",
        });
        let config: toml::Table = text.parse().unwrap();
        assert_eq!(config["content"]["realm"].as_str(), Some("demo-realm"));
        assert_eq!(config["limits"]["chat_rate"].as_integer(), Some(0));
    }
}
