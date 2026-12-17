//! HTTP/JSON client for head office (plain HTTP, no TLS in v0).

use std::time::Duration;

use serde::de::DeserializeOwned;
use serde::Serialize;
use storesync_core::{
    ApiError, ChainReport, Customer, PriceChange, PriceList, SalesBatch, SyncReply,
};

use crate::error::{Error, Result};

pub struct Client {
    base: String,
    agent: ureq::Agent,
}

impl Client {
    /// `base` is head office's root URL, such as `http://127.0.0.1:8080`.
    pub fn new(base: &str) -> Self {
        let agent = ureq::AgentBuilder::new()
            .timeout_connect(Duration::from_secs(5))
            .timeout(Duration::from_secs(30))
            .build();
        Client {
            base: base.trim_end_matches('/').to_string(),
            agent,
        }
    }

    pub fn base(&self) -> &str {
        &self.base
    }

    pub fn prices(&self) -> Result<PriceList> {
        self.get("/prices")
    }

    pub fn customers(&self) -> Result<Vec<Customer>> {
        self.get("/customers")
    }

    pub fn send_sales(&self, batch: &SalesBatch) -> Result<SyncReply> {
        self.post("/sales", batch)
    }

    pub fn change_price(&self, change: &PriceChange) -> Result<PriceList> {
        self.post("/prices", change)
    }

    pub fn report(&self) -> Result<ChainReport> {
        self.get("/report.json")
    }

    /// Any GET as text (for example the HTML report).
    pub fn get_text(&self, path: &str) -> Result<String> {
        self.agent
            .get(&format!("{}{path}", self.base))
            .call()
            .map_err(|e| http_error(path, e))?
            .into_string()
            .map_err(|e| Error::Http(format!("GET {path}: unreadable reply: {e}")))
    }

    fn get<T: DeserializeOwned>(&self, path: &str) -> Result<T> {
        let resp = self
            .agent
            .get(&format!("{}{path}", self.base))
            .call()
            .map_err(|e| http_error(path, e))?;
        resp.into_json()
            .map_err(|e| Error::Http(format!("GET {path}: unreadable reply: {e}")))
    }

    fn post<B: Serialize, T: DeserializeOwned>(&self, path: &str, body: &B) -> Result<T> {
        let resp = self
            .agent
            .post(&format!("{}{path}", self.base))
            .send_json(body)
            .map_err(|e| http_error(path, e))?;
        resp.into_json()
            .map_err(|e| Error::Http(format!("POST {path}: unreadable reply: {e}")))
    }
}

fn http_error(path: &str, e: ureq::Error) -> Error {
    match e {
        ureq::Error::Status(code, resp) => {
            let body = resp.into_string().unwrap_or_default();
            let msg = serde_json::from_str::<ApiError>(&body)
                .map(|a| a.error)
                .unwrap_or(body);
            Error::Http(format!("{path}: head office answered {code}: {msg}"))
        }
        ureq::Error::Transport(t) => Error::Http(format!("{path}: cannot reach head office: {t}")),
    }
}
