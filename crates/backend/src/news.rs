//! News between the copies of this server, over one Redis channel. Every copy listens, and hears its
//! own news the way it hears another's. Nothing here is a record of anything: what happened is in the
//! stores, and a copy that may have missed something looks there again (`Anything`).

use std::sync::atomic::Ordering::Relaxed;
use std::time::Duration;

use futures_util::StreamExt;
use redis::AsyncCommands;
use serde::{Deserialize, Serialize};
use tokio::time::{sleep, timeout};
use uuid::Uuid;

use crate::http::AppState;
use crate::notifications::engine;
use crate::store::Flushed;
use crate::triggers;

pub const CHANNEL: &str = "news";
/// How long a copy is told nothing before it asks whether it still would be.
const QUIET: Duration = Duration::from_secs(10);
const ANSWER_WITHIN: Duration = Duration::from_secs(2);

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum News {
    /// Rows wait in `staging`, which was empty. The script that put them there says so.
    Staged,
    /// Rows are queryable. The flusher's last script says so in one step with trimming them.
    Flushed(Vec<Flushed>),
    /// Frames for every open socket of `recipients`.
    Fired {
        org: String,
        recipients: Vec<String>,
        frames: Vec<String>,
    },
    /// A notification, or who it goes to, changed.
    Notifications,
    /// What is remembered of this table key (by hash), of every one, of an account's list of tables,
    /// of a session or token (by hash), or of anything an account signed in with, is old.
    Key(String),
    Keys,
    Tables(String),
    Session(String),
    Token(String),
    Account(Uuid),
    /// Nobody knows what was missed.
    Anything,
}

/// Tells every copy. Call it once the change is committed. What this copy remembers is forgotten before
/// it returns: whoever asked for the change may ask for its result next.
pub async fn tell(state: &AppState, news: Vec<News>) {
    let (heard, rest): (Vec<News>, Vec<News>) =
        news.iter().cloned().partition(|item| !matches!(item, News::Fired { .. } | News::Notifications));
    heard.iter().for_each(|item| hear(state, item));
    if publish(state, &news).await {
        return; // and heard here with everybody else
    }
    rest.iter().for_each(|item| hear(state, item));
    if state.untold.swap(true, Relaxed) {
        return; // somebody is at it
    }
    let state = state.clone();
    tokio::spawn(async move {
        loop {
            sleep(Duration::from_secs(1)).await;
            state.untold.store(false, Relaxed);
            if publish(&state, &[News::Anything]).await || state.untold.swap(true, Relaxed) {
                return;
            }
        }
    });
}

/// Its own task, so that a caller who hangs up does not take the news along.
async fn publish(state: &AppState, news: &[News]) -> bool {
    let (mut redis, text) = (state.store.redis.clone(), serde_json::to_string(news).unwrap_or_default());
    let sent = tokio::spawn(async move { timeout(ANSWER_WITHIN, redis.publish::<_, _, i64>(CHANNEL, text)).await });
    let sent = matches!(sent.await, Ok(Ok(Ok(_))));
    if !sent {
        tracing::warn!("the other copies could not be told of a change; they will be, once Redis answers");
    }
    sent
}

/// Listens for the life of the process. Whatever was said while nobody listened was missed.
pub async fn listen(state: AppState) {
    loop {
        let why = follow(&state).await.err().map_or("the connection ended".into(), |e| e.to_string());
        tracing::warn!("news of the other copies is interrupted, listening again: {why}");
        sleep(Duration::from_millis(500 + u64::from(rand()))).await;
    }
}

async fn follow(state: &AppState) -> redis::RedisResult<()> {
    let mut connection = state.store.redis_client.get_async_pubsub().await?;
    connection.subscribe(CHANNEL).await?;
    hear(state, &News::Anything);
    let (mut ask, mut said) = connection.split();
    loop {
        match timeout(QUIET, said.next()).await {
            Ok(Some(message)) => match serde_json::from_slice::<Vec<News>>(message.get_payload_bytes()) {
                Ok(news) => news.iter().for_each(|item| hear(state, item)),
                // A newer version may know news that this one does not.
                Err(_) => hear(state, &News::Anything),
            },
            Ok(None) => return Ok(()),
            Err(_) => match timeout(ANSWER_WITHIN, ask.ping::<redis::Value>()).await {
                Ok(answer) => drop(answer?),
                Err(_) => return Ok(()),
            },
        }
    }
}

fn hear(state: &AppState, news: &News) {
    match news {
        News::Staged => state.store.stager.landed.notify_one(),
        News::Flushed(landed) => triggers::landed(state, landed),
        News::Fired { org, recipients, frames } => state.hub.notify(org, recipients, frames),
        News::Notifications => engine::changed(),
        News::Key(hash) => state.keys.forget(hash),
        News::Keys => state.keys.forget_if(|_| true),
        News::Tables(org) => state.visible.forget(org),
        News::Session(id) => state.accounts.sessions.forget(id),
        News::Token(hash) => state.accounts.tokens.forget(hash),
        News::Account(uuid) => state.accounts.forget(*uuid),
        News::Anything => {
            state.keys.forget_if(|_| true);
            state.visible.forget_if(|_| true);
            state.accounts.sessions.forget_if(|_| true);
            state.accounts.tokens.forget_if(|_| true);
            state.store.stager.landed.notify_one();
            state.store.watermarks.doubt();
            state.triggers.look_again();
            engine::changed();
        }
    }
}

/// Up to a second, so that all copies do not come back to Redis at the same moment.
fn rand() -> u16 {
    u16::from_le_bytes(crate::crypto::random::<2>()) % 1_000
}
