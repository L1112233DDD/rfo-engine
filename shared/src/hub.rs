//! What a launcher asks a server besides its details: signing in, who is around, and messages.
//! One JSON [`Ask`] per `POST /launcher` on the game port, answered by one JSON [`Answer`].

use serde::{Deserialize, Serialize};

pub const PATH: &str = "/launcher";
pub const TEXT_MAX: usize = 500;
/// A launcher that does not ask for news this long has closed.
pub const SESSION_SECS: u64 = 45;

/// Not `Debug`: it carries tokens, which must not reach a log.
#[derive(Serialize, Deserialize)]
#[serde(tag = "ask", rename_all = "snake_case")]
pub enum Ask {
    /// `create` takes a free name; without it an unknown name is refused.
    SignIn { name: String, token: String, create: bool },
    /// Messages newer than `after`, and everyone who is around.
    News { session: String, after: u64 },
    /// Without `to` the message is for everyone.
    Send { session: String, to: Option<String>, text: String },
    /// Replaces the token that proves ownership of the name, and ends its other sessions.
    NewToken { session: String, old: String, new: String },
    SignOut { session: String },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "answer", rename_all = "snake_case")]
pub enum Answer {
    Welcome { session: String, name: String, role: String },
    News { people: Vec<Person>, messages: Vec<Message> },
    Done,
    Refused { why: Refusal, detail: String },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Refusal {
    /// Nobody has this name yet.
    NoAccount,
    /// The name belongs to another token.
    WrongToken,
    Banned,
    TooMany,
    /// The database does not answer.
    Unavailable,
    /// The session is over: sign in again.
    SignedOut,
    /// Nobody by that name can receive the message.
    NobodyThere,
    Invalid,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Person {
    pub name: String,
    /// In the game now; otherwise only the launcher is open.
    pub in_game: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Message {
    pub id: u64,
    pub from: String,
    pub to: Option<String>,
    pub text: String,
    /// Unix seconds.
    pub at: u64,
}
