//! Which request leads where, and who may make it.

use std::{collections::BTreeMap, sync::Arc, time::Duration};

use axum::{
    Extension, Json, Router,
    body::Bytes,
    extract::{DefaultBodyLimit, Path, Query, Request, State, rejection::BytesRejection},
    http::{HeaderMap, Method},
    response::{IntoResponse, Response},
    routing::{get, post},
};
use serde::de::DeserializeOwned;
use serde_json::Value;
use tokio::sync::oneshot;

use super::{Connection, chats, errors::Refused, stream};
use crate::{
    engine::{BadQuery, Engine, HistoryQuery, Phase, Rung},
    types::{
        action::{Action, ActionAnswers, ActionId, NewAction},
        common::Extra,
        private::{Claim, Reading, VERSION_HEADER, speaks_with},
        tables,
    },
};

/// The largest body. A note or a list of actions is far below it, and a frame may be no larger.
pub(super) const LARGEST: usize = 256 * 1024;

/// How long a list of actions is worked on before it is answered.
const ANSWER_WITHIN: Duration = Duration::from_millis(1_800);

/// The most actions of a list.
const MOST_ACTIONS: usize = 200;

type Shared = Extension<Arc<Connection>>;

/// The routes of one connection.
pub(super) fn router(engine: Engine, connection: Arc<Connection>) -> Router {
    let private = Router::new()
        .route("/claim", post(claim))
        .route("/which", get(which))
        .route("/readings", post(readings));
    #[cfg(feature = "seams")]
    let private = private.route("/seam", post(seam));
    let v1 = Router::new()
        .route("/hello", get(hello))
        .route("/schema", get(schema))
        .route("/stream", get(stream::open))
        .route("/stream/{stream}/topics", post(stream::topics))
        .route("/stream/{stream}/shows", post(stream::shows))
        .route("/actions", post(act))
        .route("/actions/{id}", get(action))
        .route("/history", get(history))
        .merge(chats::routes())
        .nest("/private", private);
    Router::new()
        .nest("/v1", v1)
        .fallback(not_here)
        .method_not_allowed_fallback(not_here)
        .layer(DefaultBodyLimit::max(LARGEST))
        .layer(Extension(connection))
        .with_state(engine)
}

/// Refuses a caller whom nobody can be named for.
pub(super) async fn for_the_known(
    engine: &Engine,
    connection: &Connection,
    what: &str,
) -> Result<(), Refused> {
    if matches!(connection.caller().await.rung, Rung::Nobody { .. }) {
        connection.log_refused(engine, what).await;
        return Err(Refused::needs_right());
    }
    Ok(())
}

/// Refuses while the engine cannot answer yet.
pub(super) fn when_ready(engine: &Engine) -> Result<(), Refused> {
    if engine.phase() < Phase::Ready {
        return Err(Refused::not_now());
    }
    Ok(())
}

async fn hello(
    State(engine): State<Engine>,
    Extension(connection): Shared,
) -> Result<Response, Refused> {
    when_ready(&engine)?;
    Ok(Json(engine.hello(connection.caller().await)).into_response())
}

async fn schema(State(engine): State<Engine>) -> Result<Response, Refused> {
    when_ready(&engine)?;
    Ok(Json(Engine::schema()).into_response())
}

pub(super) fn body(bytes: Result<Bytes, BytesRejection>) -> Result<Bytes, Refused> {
    bytes.map_err(|_| Refused::too_large())
}

pub(super) fn json<T: DeserializeOwned>(bytes: &[u8]) -> Result<T, Refused> {
    serde_json::from_slice(bytes)
        .map_err(|_| Refused::bad("The body is not what it should be.", None)) // PLACEHOLDER(copy)
}

async fn act(
    State(engine): State<Engine>,
    Extension(connection): Shared,
    bytes: Result<Bytes, BytesRejection>,
) -> Result<Response, Refused> {
    let list = json(&body(bytes)?)?;
    Ok(Json(answer(&engine, &connection, &list, None).await?).into_response())
}

/// Asks for the actions of a list, and says what each is by the time of the answer. `turn` as in
/// [`Engine::act`].
pub(super) async fn answer(
    engine: &Engine,
    connection: &Connection,
    list: &Value,
    turn: Option<oneshot::Sender<()>>,
) -> Result<ActionAnswers, Refused> {
    let caller = connection.caller().await;
    let (list, stop_on_refusal) = read_list(list)?;
    let until = engine.clock().boot().saturating_add(ANSWER_WITHIN);
    let actions = engine.act(caller, list, stop_on_refusal, until, turn).await;
    let no_right = |action: &Action| {
        let error = action.error.as_ref();
        error.is_some_and(|error| error.error == "no_right")
    };
    if actions.iter().any(no_right) {
        connection.log_refused(engine, "POST /actions").await;
    }
    Ok(ActionAnswers {
        actions,
        extra: Extra::default(),
    })
}

/// The actions of a list, each with the place of the one that cannot be read.
fn read_list(list: &Value) -> Result<(Vec<NewAction>, bool), Refused> {
    let actions = list["actions"]
        .as_array()
        .filter(|actions| (1..=MOST_ACTIONS).contains(&actions.len()))
        .ok_or_else(|| {
            Refused::bad(
                "A list holds 1 to 200 actions.", // PLACEHOLDER(copy)
                Some("/actions".to_owned()),
            )
        })?;
    let actions = actions
        .iter()
        .enumerate()
        .map(|(place, action)| {
            serde_json::from_value(action.clone()).map_err(|_| {
                Refused::bad(
                    "This is no action.", // PLACEHOLDER(copy)
                    Some(format!("/actions/{place}")),
                )
            })
        })
        .collect::<Result<Vec<NewAction>, Refused>>()?;
    let stop_on_refusal = list["stop_on_refusal"].as_bool().unwrap_or(true);
    Ok((actions, stop_on_refusal))
}

async fn action(
    State(engine): State<Engine>,
    Extension(connection): Shared,
    Path(id): Path<String>,
) -> Result<Response, Refused> {
    for_the_known(&engine, &connection, "GET /actions/{id}").await?;
    when_ready(&engine)?;
    let missing = || Refused::no_object("There is no action with this id."); // PLACEHOLDER(copy)
    let id = ActionId::new(id).map_err(|_| missing())?;
    let action = engine.action(connection.caller().await, &id).await;
    let action = action.map_err(|_| Refused::not_now())?;
    Ok(Json(action.ok_or_else(missing)?).into_response())
}

async fn history(
    State(engine): State<Engine>,
    Extension(connection): Shared,
    Query(query): Query<BTreeMap<String, String>>,
) -> Result<Response, Refused> {
    for_the_known(&engine, &connection, "GET /history").await?;
    when_ready(&engine)?;
    let query = HistoryQuery::read(&query).map_err(|BadQuery(field)| {
        Refused::bad(
            "The query is not what it should be.",
            Some(format!("/{field}")),
        ) // PLACEHOLDER(copy)
    })?;
    let page = engine.history(query).await;
    Ok(Json(page.map_err(|_| Refused::not_now())?).into_response())
}

// ---- private messages

/// Refuses a message from another minor version. Its clauth does then what it does without an
/// engine.
fn from_the_same_version(headers: &HeaderMap) -> Result<(), Refused> {
    let version = headers
        .get(VERSION_HEADER)
        .and_then(|version| version.to_str().ok());
    if version.is_some_and(speaks_with) {
        Ok(())
    } else {
        Err(Refused::unavailable())
    }
}

/// Another host wants to be the engine. A daemon that the system started is a caller that nobody
/// can be named for, so of those only one from another namespace is refused.
async fn claim(
    State(engine): State<Engine>,
    Extension(connection): Shared,
    bytes: Result<Bytes, BytesRejection>,
) -> Result<Response, Refused> {
    if let Rung::Session(_) | Rung::Nobody { elsewhere: true } = connection.caller().await.rung {
        connection.log_refused(&engine, "claim").await;
        return Err(Refused::needs_right());
    }
    let claim: Claim = json(&body(bytes)?)?;
    Ok(stream::answer_claim(&engine, claim.host))
}

async fn which(
    State(engine): State<Engine>,
    headers: HeaderMap,
    Query(query): Query<BTreeMap<String, String>>,
) -> Result<Response, Refused> {
    from_the_same_version(&headers)?;
    when_ready(&engine)?;
    let pid = query
        .get("pid")
        .map(|pid| pid.parse())
        .transpose()
        .map_err(|_| Refused::bad("This is no process id.", None))?; // PLACEHOLDER(copy)
    Ok(Json(engine.which(pid).await).into_response())
}

async fn readings(
    State(engine): State<Engine>,
    Extension(connection): Shared,
    headers: HeaderMap,
    bytes: Result<Bytes, BytesRejection>,
) -> Result<Response, Refused> {
    from_the_same_version(&headers)?;
    for_the_known(&engine, &connection, "a reading").await?;
    let reading: Reading = json(&body(bytes)?)?;
    let is_plain = engine.home().reading_of(&reading.session).is_some();
    if !is_plain || reading.v != Reading::V {
        return Err(Refused::bad("This is no reading.", None)); // PLACEHOLDER(copy)
    }
    if engine.take_reading(reading).await {
        Ok(Json(Value::Null).into_response())
    } else {
        Err(Refused::not_now())
    }
}

#[cfg(feature = "seams")]
async fn seam(
    State(engine): State<Engine>,
    Extension(connection): Shared,
    bytes: Result<Bytes, BytesRejection>,
) -> Result<Response, Refused> {
    for_the_known(&engine, &connection, "a seam").await?;
    when_ready(&engine)?;
    let ask = json(&body(bytes)?)?;
    let action = engine.seam(ask, connection.caller().await).await;
    Ok(Json(action).into_response())
}

// ---- everything else

/// A route that this build does not have: one of the contract, or none at all.
async fn not_here(
    State(engine): State<Engine>,
    Extension(connection): Shared,
    request: Request,
) -> Refused {
    let what = format!("{} {}", request.method(), request.uri().path());
    if let Err(refused) = for_the_known(&engine, &connection, &what).await {
        return refused;
    }
    if is_of_the_contract(request.method(), request.uri().path()) {
        Refused::unavailable()
    } else {
        Refused::no_object("There is no such route.") // PLACEHOLDER(copy)
    }
}

fn is_of_the_contract(method: &Method, path: &str) -> bool {
    let Some(path) = path.strip_prefix("/v1") else {
        return false;
    };
    tables()
        .iter()
        .flat_map(|(_, tables)| &tables.reads)
        .filter_map(|row| row.route.split_once(' '))
        .any(|(its_method, its_path)| {
            its_method == method.as_str()
                && its_path.split('/').count() == path.split('/').count()
                && its_path
                    .split('/')
                    .zip(path.split('/'))
                    .all(|(wanted, given)| wanted.starts_with('{') || wanted == given)
        })
}
