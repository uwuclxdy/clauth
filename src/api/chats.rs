//! The routes of the chats. A chat holds what a person and an agent said to each other, so a
//! program that nobody can be named for gets none of it.

use std::{collections::BTreeMap, sync::Arc};

use axum::{
    Extension, Json, Router,
    extract::{Path, Query, State},
    http::header,
    response::{IntoResponse, Response},
    routing::get,
};

use super::{
    Connection,
    errors::Refused,
    routes::{for_the_known, when_ready},
};
use crate::{
    engine::{Engine, ItemsQuery, NoChat},
    types::private::chat::ChatQuery,
};

type Shared = Extension<Arc<Connection>>;
type Asked = Query<BTreeMap<String, String>>;

pub(super) fn routes() -> Router<Engine> {
    Router::new()
        .route("/sessions", get(sessions))
        .route("/sessions/{id}", get(session))
        .route("/sessions/{id}/items", get(items))
        .route("/sessions/{id}/raw", get(raw))
        .route("/blobs/{ref}", get(blob))
}

impl From<NoChat> for Refused {
    fn from(why: NoChat) -> Self {
        match why {
            NoChat::NotFound => Self::no_object("There is no such session."), // PLACEHOLDER(copy)
            NoChat::NoItem(item) => {
                Self::bad("There is no such item in this chat.", Some(item)) // PLACEHOLDER(copy)
            }
            NoChat::NotNow => Self::not_read(),
        }
    }
}

/// A number of the query, `None` when it names none.
fn number(asked: &BTreeMap<String, String>, name: &str) -> Result<Option<u64>, Refused> {
    let number = asked.get(name).map(|number| number.parse());
    let bad = |_| Refused::bad("This is no number.", None); // PLACEHOLDER(copy)
    number.transpose().map_err(bad)
}

/// How many a page may hold; none asked for is 40.
fn limit(asked: &BTreeMap<String, String>) -> Result<Option<u64>, Refused> {
    match number(asked, "limit")? {
        Some(0) => Err(Refused::bad(
            "A page holds at least one item.", // PLACEHOLDER(copy)
            Some("limit".to_owned()),
        )),
        limit => Ok(limit),
    }
}

fn wanted(asked: &BTreeMap<String, String>) -> Result<ItemsQuery, Refused> {
    Ok(ItemsQuery {
        before: number(asked, "before")?,
        from: number(asked, "from")?,
        around: asked.get("around").cloned(),
        is_reset: asked.contains_key("after"),
        limit: limit(asked)?,
    })
}

async fn sessions(
    State(engine): State<Engine>,
    Extension(connection): Shared,
    Query(asked): Asked,
) -> Result<Response, Refused> {
    for_the_known(&engine, &connection, "GET /sessions").await?;
    when_ready(&engine)?;
    let before = asked.get("before").map(|before| {
        let (at, id) = before.split_once('_')?;
        Some((at.parse().ok()?, id.to_owned()))
    });
    let bad = || Refused::bad("This is no place in the list.", None); // PLACEHOLDER(copy)
    let mut limit = limit(&asked)?.unwrap_or(40);
    // Nobody can say yet which profile or project a chat belongs to, and none is archived.
    let is_none = ["project", "profile"]
        .iter()
        .any(|name| asked.contains_key(*name))
        || asked
            .get("archived")
            .is_some_and(|archived| archived == "true")
        || asked
            .get("harness")
            .is_some_and(|harness| harness != "claude");
    if is_none {
        limit = 0;
    }
    let query = ChatQuery {
        every_role: asked.get("role").is_some_and(|role| role == "all"),
        parent: asked.get("parent").cloned(),
        before: before.map(|before| before.ok_or_else(bad)).transpose()?,
        limit: usize::try_from(limit).unwrap_or(usize::MAX),
    };
    Ok(Json(engine.sessions(query).await?).into_response())
}

async fn session(
    State(engine): State<Engine>,
    Extension(connection): Shared,
    Path(id): Path<String>,
) -> Result<Response, Refused> {
    for_the_known(&engine, &connection, "GET /sessions/{id}").await?;
    when_ready(&engine)?;
    Ok(Json(engine.session(&id).await?).into_response())
}

async fn items(
    State(engine): State<Engine>,
    Extension(connection): Shared,
    Path(id): Path<String>,
    Query(asked): Asked,
) -> Result<Response, Refused> {
    for_the_known(&engine, &connection, "GET /sessions/{id}/items").await?;
    when_ready(&engine)?;
    Ok(Json(engine.items(&id, wanted(&asked)?).await?).into_response())
}

async fn raw(
    State(engine): State<Engine>,
    Extension(connection): Shared,
    Path(id): Path<String>,
    Query(asked): Asked,
) -> Result<Response, Refused> {
    for_the_known(&engine, &connection, "GET /sessions/{id}/raw").await?;
    when_ready(&engine)?;
    let rows = engine.raw(&id, wanted(&asked)?).await?;
    Ok(([(header::CONTENT_TYPE, "application/json")], rows).into_response())
}

async fn blob(
    State(engine): State<Engine>,
    Extension(connection): Shared,
    Path(reference): Path<String>,
) -> Result<Response, Refused> {
    for_the_known(&engine, &connection, "GET /blobs/{ref}").await?;
    when_ready(&engine)?;
    let (media, text) = engine.text_behind(&reference).await?;
    let media = format!("{media}; charset=utf-8");
    Ok(([(header::CONTENT_TYPE, media)], text).into_response())
}
