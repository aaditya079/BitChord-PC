//! ListenBrainz scrobbling: "playing_now" when a song starts, and a scrobble once it
//! has played half its length or 4 minutes.
//!
//! Scrobbles that cannot be sent immediately (offline, service down) wait in
//! `listenbrainz_queue.json` and are retried with the next play.

use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex};

pub use crate::lastfm::Scrobble;
use serde_json::json;

const ROOT: &str = "https://api.listenbrainz.org/1/";
const VAULT: &str = "listenbrainz";
const BATCH: usize = 50;
/// Maximum offline scrobbles retained in the FIFO queue.
const MAX_QUEUE: usize = 500;

struct Session {
    user_name: String,
    token: String,
}

struct State {
    session: Option<Session>,
    data_dir: PathBuf,
    queue: Vec<Scrobble>,
    session_gen: u64,
}

static STATE: LazyLock<Mutex<State>> = LazyLock::new(|| {
    Mutex::new(State {
        session: None,
        data_dir: PathBuf::new(),
        queue: Vec::new(),
        session_gen: 0,
    })
});

static SENDING: LazyLock<tokio::sync::Mutex<()>> = LazyLock::new(Default::default);

/// Load the saved token and any scrobbles still waiting to be sent.
pub fn init(data_dir: &Path) {
    let session = crate::vault::get(VAULT, data_dir).and_then(|b| {
        let s = String::from_utf8(b).ok()?;
        let (user_name, token) = s.split_once('\n')?;
        Some(Session {
            user_name: user_name.to_owned(),
            token: token.to_owned(),
        })
    });
    let mut queue: Vec<Scrobble> = std::fs::read(data_dir.join("listenbrainz_queue.json"))
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default();
    trim_queue(&mut queue);
    *STATE.lock().unwrap_or_else(|e| e.into_inner()) = State {
        session,
        data_dir: data_dir.to_owned(),
        queue,
        session_gen: 0,
    };
}

/// The connected ListenBrainz user name.
pub fn user() -> Option<String> {
    STATE.lock().unwrap_or_else(|e| e.into_inner()).session.as_ref().map(|s| s.user_name.clone())
}

/// Disconnect and clear the saved token and queue.
pub fn sign_out() {
    let mut st = STATE.lock().unwrap_or_else(|e| e.into_inner());
    st.session = None;
    st.queue.clear();
    st.session_gen = st.session_gen.wrapping_add(1);
    save_queue(&st);
    crate::vault::delete(VAULT, &st.data_dir);
}

/// Validates a user token against the ListenBrainz API and saves the session if valid.
pub async fn sign_in(http: &reqwest::Client, token: &str, data_dir: &Path) -> anyhow::Result<String> {
    let token = token.trim();
    if token.is_empty() {
        anyhow::bail!("Token cannot be empty");
    }

    let resp = http
        .get(format!("{ROOT}validate-token"))
        .header("Authorization", format!("Token {token}"))
        .send()
        .await?;

    if !resp.status().is_success() {
        anyhow::bail!("ListenBrainz returned status {}", resp.status());
    }

    let body: serde_json::Value = resp.json().await?;
    let valid = body["valid"].as_bool().unwrap_or(false);
    if !valid {
        let msg = body["message"].as_str().unwrap_or("Invalid user token");
        anyhow::bail!("{msg}");
    }

    let user_name = body["user_name"]
        .as_str()
        .unwrap_or("ListenBrainz User")
        .to_owned();

    crate::vault::set(VAULT, data_dir, format!("{user_name}\n{token}").as_bytes())?;
    {
        let mut st = STATE.lock().unwrap_or_else(|e| e.into_inner());
        st.data_dir = data_dir.to_owned();
        st.queue.clear();
        st.session_gen = st.session_gen.wrapping_add(1);
        st.session = Some(Session {
            user_name: user_name.clone(),
            token: token.to_owned(),
        });
        save_queue(&st);
    }

    log::info!("listenbrainz: connected as {user_name}");
    Ok(user_name)
}

/// Update "playing_now" status on ListenBrainz.
pub async fn now_playing(http: &reqwest::Client, s: &Scrobble) {
    let Some(token) = token() else { return };
    let mut metadata = json!({
        "artist_name": s.artist,
        "track_name": s.track,
        "additional_info": {
            "media_player": "BitChord PC",
            "submission_client": "BitChord PC"
        }
    });

    if let Some(album) = &s.album {
        metadata["release_name"] = json!(album);
    }
    if let Some(dur) = s.duration {
        metadata["additional_info"]["duration_ms"] = json!(dur.saturating_mul(1000));
    }

    let body = json!({
        "listen_type": "playing_now",
        "payload": [
            {
                "track_metadata": metadata
            }
        ]
    });

    match http
        .post(format!("{ROOT}submit-listens"))
        .header("Authorization", format!("Token {token}"))
        .json(&body)
        .send()
        .await
    {
        Ok(r) if r.status().is_success() => {
            log::debug!("listenbrainz: playing now {} - {}", s.artist, s.track);
        }
        Ok(r) => {
            log::warn!("listenbrainz: playing now failed with status {}", r.status());
        }
        Err(e) => {
            log::warn!("listenbrainz: playing now failed: {e:#}");
        }
    }
}

/// Scrobble `s`, flushing any earlier queued listens from disk.
pub async fn scrobble(http: &reqwest::Client, s: Scrobble) {
    let initial_gen = STATE.lock().unwrap_or_else(|e| e.into_inner()).session_gen;
    let _sending = SENDING.lock().await;

    let (token, cur_gen) = {
        let mut st = STATE.lock().unwrap_or_else(|e| e.into_inner());
        if st.session_gen != initial_gen {
            return;
        }
        let Some(t) = st.session.as_ref().map(|s| s.token.clone()) else { return };
        enqueue_bounded(&mut st.queue, s);
        save_queue(&st);
        (t, st.session_gen)
    };

    loop {
        let batch: Vec<Scrobble> = {
            let st = STATE.lock().unwrap_or_else(|e| e.into_inner());
            if st.session_gen != cur_gen {
                break;
            }
            st.queue.iter().take(BATCH).cloned().collect()
        };
        if batch.is_empty() {
            break;
        }

        let payload: Vec<serde_json::Value> = batch
            .iter()
            .map(|item| {
                let mut meta = json!({
                    "artist_name": item.artist,
                    "track_name": item.track,
                    "additional_info": {
                        "media_player": "BitChord PC",
                        "submission_client": "BitChord PC"
                    }
                });
                if let Some(album) = &item.album {
                    meta["release_name"] = json!(album);
                }
                if let Some(dur) = item.duration {
                    meta["additional_info"]["duration_ms"] = json!(dur.saturating_mul(1000));
                }

                json!({
                    "listened_at": item.timestamp,
                    "track_metadata": meta
                })
            })
            .collect();

        let body = json!({
            "listen_type": if batch.len() == 1 { "single" } else { "import" },
            "payload": payload
        });

        match http
            .post(format!("{ROOT}submit-listens"))
            .header("Authorization", format!("Token {token}"))
            .json(&body)
            .send()
            .await
        {
            Ok(r) if r.status().is_success() => {
                log::info!("listenbrainz: scrobbled {} listens", batch.len());
                let mut st = STATE.lock().unwrap_or_else(|e| e.into_inner());
                if st.session_gen == cur_gen && st.queue.len() >= batch.len() {
                    st.queue.drain(..batch.len());
                    save_queue(&st);
                }
            }
            Ok(r) if r.status() == reqwest::StatusCode::UNAUTHORIZED => {
                log::warn!("listenbrainz: unauthorized token; signing out");
                {
                    let mut st = STATE.lock().unwrap_or_else(|e| e.into_inner());
                    if st.session_gen == cur_gen {
                        st.session = None;
                        st.queue.clear();
                        save_queue(&st);
                        crate::vault::delete(VAULT, &st.data_dir);
                        st.session_gen = st.session_gen.wrapping_add(1);
                    }
                }
                break;
            }
            Ok(r) => {
                log::warn!(
                    "listenbrainz: scrobble returned status {}, keeping {} for later",
                    r.status(),
                    batch.len()
                );
                save_queue(&STATE.lock().unwrap_or_else(|e| e.into_inner()));
                break;
            }
            Err(e) => {
                log::warn!("listenbrainz: scrobble failed, keeping {} for later: {e:#}", batch.len());
                save_queue(&STATE.lock().unwrap_or_else(|e| e.into_inner()));
                break;
            }
        }
    }
}

fn token() -> Option<String> {
    STATE.lock().unwrap_or_else(|e| e.into_inner()).session.as_ref().map(|s| s.token.clone())
}

fn trim_queue(queue: &mut Vec<Scrobble>) {
    if queue.len() > MAX_QUEUE {
        let excess = queue.len() - MAX_QUEUE;
        queue.drain(..excess);
    }
}

fn enqueue_bounded(queue: &mut Vec<Scrobble>, item: Scrobble) {
    queue.push(item);
    trim_queue(queue);
}

fn write_queue_atomic(path: &Path, queue: &[Scrobble]) {
    if queue.is_empty() {
        let _ = std::fs::remove_file(path);
        return;
    }
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        let _ = std::fs::create_dir_all(parent);
    }
    let Ok(json) = serde_json::to_vec(queue) else {
        return;
    };
    let tmp = path.with_extension("json.tmp");
    if std::fs::write(&tmp, json).is_ok()
        && std::fs::rename(&tmp, path).is_err()
    {
        let _ = std::fs::remove_file(&tmp);
    }
}

fn save_queue(st: &State) {
    if st.data_dir.as_os_str().is_empty() {
        return;
    }
    write_queue_atomic(&st.data_dir.join("listenbrainz_queue.json"), &st.queue);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn queue_fifo_cap_and_atomic_round_trip() {
        let mut queue = Vec::new();
        for i in 0..(MAX_QUEUE + 25) {
            enqueue_bounded(
                &mut queue,
                Scrobble {
                    artist: format!("Artist {i}"),
                    track: format!("Track {i}"),
                    album: Some("Album".into()),
                    duration: Some(210),
                    timestamp: i as i64,
                },
            );
        }
        assert_eq!(queue.len(), MAX_QUEUE);
        assert_eq!(queue.first().map(|s| s.timestamp), Some(25));
        assert_eq!(queue.last().map(|s| s.timestamp), Some((MAX_QUEUE + 24) as i64));

        let path = std::env::temp_dir().join(format!("bitchord_listenbrainz_queue_test_{}.json", std::process::id()));
        let tmp = path.with_extension("json.tmp");
        write_queue_atomic(&path, &queue);
        assert!(!tmp.exists());

        let loaded: Vec<Scrobble> = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        assert_eq!(loaded, queue);

        write_queue_atomic(&path, &[]);
        assert!(!path.exists());
        assert!(!tmp.exists());
    }
}
