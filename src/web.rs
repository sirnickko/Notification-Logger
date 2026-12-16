use axum::{
    Json, Router,
    extract::{Query, State},
    http::StatusCode,
    response::{Html, IntoResponse},
    routing::get,
};
use serde::{Deserialize, Serialize};
use std::sync::{Arc, mpsc};
use std::thread;

use crate::{open_read_db, query_logs, query_stats};

pub const DASHBOARD_ADDR: &str = "127.0.0.1:8080";
pub const DASHBOARD_URL: &str = "http://127.0.0.1:8080";

const DASHBOARD_HTML: &str = include_str!("dashboard.html");

#[derive(Clone)]
struct AppState {
    db_path: String,
}

#[derive(Debug, Deserialize)]
struct LogsQuery {
    q: Option<String>,
    sender: Option<String>,
    limit: Option<usize>,
}

#[derive(Debug, Serialize)]
struct ApiError {
    error: String,
}

pub fn spawn_dashboard_server(db_path: String) -> Result<(), String> {
    let (tx, rx) = mpsc::sync_channel::<Result<(), String>>(1);

    thread::Builder::new()
        .name("web-dashboard".to_string())
        .spawn(move || {
            let rt = match tokio::runtime::Builder::new_multi_thread()
                .enable_all()
                .build()
            {
                Ok(rt) => rt,
                Err(err) => {
                    let _ = tx.send(Err(format!("Failed to start Tokio runtime: {err}")));
                    return;
                }
            };

            rt.block_on(async move {
                let listener = match tokio::net::TcpListener::bind(DASHBOARD_ADDR).await {
                    Ok(l) => l,
                    Err(err) => {
                        let _ = tx.send(Err(format!(
                            "Failed to bind dashboard to {DASHBOARD_ADDR}: {err}"
                        )));
                        return;
                    }
                };

                let _ = tx.send(Ok(()));
                let app = build_router(db_path);
                if let Err(err) = axum::serve(listener, app).await {
                    eprintln!("[error] Dashboard server stopped: {err}");
                }
            });
        })
        .map_err(|err| format!("Failed to spawn web dashboard thread: {err}"))?;

    rx.recv()
        .map_err(|err| format!("Dashboard startup channel closed: {err}"))?
}

fn build_router(db_path: String) -> Router {
    let state = Arc::new(AppState { db_path });
    Router::new()
        .route("/", get(serve_dashboard))
        .route("/api/logs", get(get_logs))
        .route("/api/stats", get(get_stats))
        .with_state(state)
}

async fn serve_dashboard() -> Html<&'static str> {
    Html(DASHBOARD_HTML)
}

async fn get_logs(
    State(state): State<Arc<AppState>>,
    Query(params): Query<LogsQuery>,
) -> impl IntoResponse {
    let db_path = state.db_path.clone();
    let result = tokio::task::spawn_blocking(move || {
        let conn = open_read_db(&db_path)?;
        query_logs(
            &conn,
            params.q.as_deref(),
            params.sender.as_deref(),
            params.limit,
        )
    })
    .await;

    match result {
        Ok(Ok(records)) => (StatusCode::OK, Json(records)).into_response(),
        Ok(Err(err)) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(ApiError {
                error: format!("Database query failed: {err}"),
            }),
        )
            .into_response(),
        Err(err) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(ApiError {
                error: format!("Worker task failed: {err}"),
            }),
        )
            .into_response(),
    }
}

async fn get_stats(State(state): State<Arc<AppState>>) -> impl IntoResponse {
    let db_path = state.db_path.clone();
    let result = tokio::task::spawn_blocking(move || {
        let conn = open_read_db(&db_path)?;
        query_stats(&conn)
    })
    .await;

    match result {
        Ok(Ok(stats)) => (StatusCode::OK, Json(stats)).into_response(),
        Ok(Err(err)) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(ApiError {
                error: format!("Database stats query failed: {err}"),
            }),
        )
            .into_response(),
        Err(err) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(ApiError {
                error: format!("Worker task failed: {err}"),
            }),
        )
            .into_response(),
    }
}
