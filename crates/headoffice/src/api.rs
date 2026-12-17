//! HTTP routes, independent of the server library so they can be tested
//! as plain function calls.
//!
//! | Method | Path           | Body / reply                                   |
//! |--------|----------------|------------------------------------------------|
//! | GET    | `/prices`      | `PriceList`                                    |
//! | POST   | `/prices`      | `PriceChange` -> `PriceList`                   |
//! | GET    | `/customers`   | `[Customer]`                                   |
//! | POST   | `/sales`       | `SalesBatch` -> `SyncReply`                    |
//! | GET    | `/report`      | HTML, optional `?date=YYYY-MM-DD`              |
//! | GET    | `/report.json` | `ChainReport`, optional `?date=YYYY-MM-DD`     |
//! | GET    | `/health`      | `ok`                                           |

use serde::de::DeserializeOwned;
use serde::Serialize;
use storesync_core::{ApiError, PriceChange, SalesBatch};

use crate::html;
use crate::store::{Error, HeadOffice};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Response {
    pub status: u16,
    pub content_type: &'static str,
    pub body: String,
}

impl Response {
    fn json<T: Serialize>(status: u16, value: &T) -> Self {
        Response {
            status,
            content_type: "application/json",
            body: serde_json::to_string(value).expect("replies serialize"),
        }
    }

    fn error(status: u16, msg: impl Into<String>) -> Self {
        Self::json(status, &ApiError { error: msg.into() })
    }

    fn from_error(e: Error) -> Self {
        match e {
            Error::Invalid(m) => Self::error(422, m),
            Error::NotFound(m) => Self::error(404, m),
            Error::Conflict(m) => Self::error(409, m),
            Error::Db(_) | Error::Io(_) => {
                eprintln!("headoffice: internal error: {e}");
                Self::error(500, "internal error, see the head office log")
            }
        }
    }
}

/// Handles one request. `url` is the path with its query string.
pub fn handle(hq: &mut HeadOffice, method: &str, url: &str, body: &[u8], now: i64) -> Response {
    let (path, query) = url.split_once('?').unwrap_or((url, ""));
    let result = match (method, path) {
        ("GET", "/health") => Ok(Response {
            status: 200,
            content_type: "text/plain; charset=utf-8",
            body: "ok\n".to_string(),
        }),
        ("GET", "/prices") => hq.price_list().map(|p| Response::json(200, &p)),
        ("POST", "/prices") => match parse::<PriceChange>(body) {
            Ok(change) => hq
                .change_price(&change, now)
                .map(|p| Response::json(200, &p)),
            Err(r) => return r,
        },
        ("GET", "/customers") => hq.customers().map(|c| Response::json(200, &c)),
        ("POST", "/sales") => match parse::<SalesBatch>(body) {
            Ok(batch) => hq.receive(&batch, now).map(|r| Response::json(200, &r)),
            Err(r) => return r,
        },
        ("GET", "/report") | ("GET", "/") | ("GET", "/report.json") => {
            let date = match date_param(query) {
                Ok(d) => d,
                Err(r) => return r,
            };
            hq.report(date.as_deref()).map(|report| {
                if path == "/report.json" {
                    Response::json(200, &report)
                } else {
                    Response {
                        status: 200,
                        content_type: "text/html; charset=utf-8",
                        body: html::report(&report),
                    }
                }
            })
        }
        (_, "/health" | "/prices" | "/customers" | "/sales" | "/report" | "/report.json" | "/") => {
            return Response::error(405, format!("{method} not allowed on {path}"))
        }
        _ => return Response::error(404, format!("no route for {path}")),
    };
    result.unwrap_or_else(Response::from_error)
}

fn parse<T: DeserializeOwned>(body: &[u8]) -> Result<T, Response> {
    serde_json::from_slice(body).map_err(|e| Response::error(400, format!("bad JSON body: {e}")))
}

/// Reads `date=YYYY-MM-DD` from a query string.
fn date_param(query: &str) -> Result<Option<String>, Response> {
    for pair in query.split('&').filter(|p| !p.is_empty()) {
        let (k, v) = pair.split_once('=').unwrap_or((pair, ""));
        if k == "date" {
            let b = v.as_bytes();
            let ok = b.len() == 10
                && b.iter().enumerate().all(|(i, c)| {
                    if i == 4 || i == 7 {
                        *c == b'-'
                    } else {
                        c.is_ascii_digit()
                    }
                });
            if !ok {
                return Err(Response::error(400, "date must be YYYY-MM-DD"));
            }
            return Ok(Some(v.to_string()));
        }
    }
    Ok(None)
}
