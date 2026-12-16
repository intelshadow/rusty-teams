//! The account's service region (`emea`, `amer`, `apac`, ...) in the `teams.cloud.microsoft`
//! paths: `api/chatsvc/{region}`, `api/csa/{region}`, `api/mt/{region}` and `api/nss/{region}`.
//!
//! Teams reads it from `POST api/authsvc/v1.0/authz` (`regionGtms`). A chat in another region
//! answers `404 LocationLookupFailed`, so a fixed region breaks every account outside it.

use std::collections::HashMap;
use std::sync::{LazyLock, RwLock};

use serde_json::{Value, json};
use session::{App, Scope, Session};
use url::Url;

/// The region before `authz` answered, or when it gave none.
pub const FALLBACK: &str = "emea";
const DISCOVER_BODY: &str = include_str!("../assets/chat_region.js");
const CHAT_HOST_SUFFIX: &str = ".ng.msg.teams.microsoft.com";
const AFD_HOSTS: [&str; 3] = [
    "teams.cloud.microsoft",
    "teams.microsoft.com",
    "teams.cloud.microsoft.mcas.ms",
];

/// Regions known per tenant; `None` is the session's home tenant.
static REGIONS: LazyLock<RwLock<HashMap<Option<String>, String>>> = LazyLock::new(RwLock::default);

/// The region of the session's tenant. A guest tenant whose region is not known yet takes the
/// home tenant's, the likelier guess; without either it is `FALLBACK`.
pub fn of(session: &Session) -> String {
    of_tenant(session.tenant())
}

fn of_tenant(tenant: Option<&str>) -> String {
    let Ok(regions) = REGIONS.read() else {
        return FALLBACK.to_owned();
    };
    regions
        .get(&tenant.map(str::to_owned))
        .or_else(|| regions.get(&None))
        .cloned()
        .unwrap_or_else(|| FALLBACK.to_owned())
}

/// Uses `region` for the session's tenant, e.g. the one a previous run found, so clients built
/// from now on do not wait for `authz`. Returns false, changing nothing, for a value that is no
/// region label.
pub fn remember(session: &Session, region: &str) -> bool {
    remember_for(session.tenant(), region)
}

fn remember_for(tenant: Option<&str>, region: &str) -> bool {
    if !is_region(region) {
        return false;
    }
    if let Ok(mut regions) = REGIONS.write() {
        regions.insert(tenant.map(str::to_owned), region.to_owned());
    }
    true
}

/// Asks `authz` for the session's region and keeps it for `of`; clients built afterwards use
/// it. `None` when `authz` gave none: whatever `of` had stays.
pub async fn resolve(session: &Session) -> Option<String> {
    let scope = Scope::new("https://api.spaces.skype.com", "authorization.readwrite");
    let answer = session
        .run_with_token(App::Teams, &scope, DISCOVER_BODY, &json!({}), false)
        .await;
    let region = answer.ok().as_ref().and_then(region_from_answer);
    match &region {
        Some(region) => {
            remember(session, region);
        }
        None => log::warn!("chat region: authz gave none, keeping {}", of(session)),
    }
    region
}

/// `chatServiceAfd` (`https://teams.cloud.microsoft/api/chatsvc/amer`) first, then the
/// `chatService` host (`https://amer.ng.msg.teams.microsoft.com`), then the top-level `region`.
pub fn region_from_answer(answer: &Value) -> Option<String> {
    let text = |key: &str| answer.get(key).and_then(Value::as_str);
    text("chatServiceAfd")
        .and_then(from_afd)
        .or_else(|| text("chatService").and_then(from_chat_host))
        .or_else(|| {
            text("region")
                .filter(|region| is_region(region))
                .map(str::to_owned)
        })
}

fn from_afd(gtm: &str) -> Option<String> {
    let url = Url::parse(gtm).ok()?;
    if url.scheme() != "https" || !AFD_HOSTS.contains(&url.host_str()?) {
        return None;
    }
    let region = url
        .path()
        .trim_end_matches('/')
        .strip_prefix("/api/chatsvc/")?;
    is_region(region).then(|| region.to_owned())
}

fn from_chat_host(gtm: &str) -> Option<String> {
    let url = Url::parse(gtm).ok()?;
    if url.scheme() != "https" {
        return None;
    }
    let region = url.host_str()?.strip_suffix(CHAT_HOST_SUFFIX)?;
    is_region(region).then(|| region.to_owned())
}

/// It goes into URL paths, so only a short lowercase label passes.
fn is_region(text: &str) -> bool {
    (2..=16).contains(&text.len())
        && text
            .bytes()
            .next()
            .is_some_and(|byte| byte.is_ascii_lowercase())
        && text
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-')
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_afd_chat_service_path() {
        let answer = json!({
            "chatServiceAfd": "https://teams.cloud.microsoft/api/chatsvc/amer",
            "chatService": "https://apac.ng.msg.teams.microsoft.com",
            "region": "emea",
        });
        assert_eq!(region_from_answer(&answer).as_deref(), Some("amer"));
        let slash = json!({"chatServiceAfd": "https://teams.microsoft.com/api/chatsvc/apac/"});
        assert_eq!(region_from_answer(&slash).as_deref(), Some("apac"));
    }

    #[test]
    fn falls_back_to_the_chat_host_then_the_region() {
        let host = json!({"chatServiceAfd": null, "chatService": "https://amer.ng.msg.teams.microsoft.com"});
        assert_eq!(region_from_answer(&host).as_deref(), Some("amer"));
        let region = json!({"region": "apac"});
        assert_eq!(region_from_answer(&region).as_deref(), Some("apac"));
    }

    #[test]
    fn a_tenant_keeps_its_own_region_and_a_guest_falls_back_to_the_home_one() {
        // REGIONS is shared by all tests: only this test touches these tenants and the home key.
        assert_eq!(of_tenant(Some("region-test-guest-a")), of_tenant(None));
        assert!(remember_for(None, "amer"));
        assert!(remember_for(Some("region-test-guest-b"), "apac"));
        assert_eq!(of_tenant(None), "amer");
        assert_eq!(of_tenant(Some("region-test-guest-b")), "apac");
        assert_eq!(of_tenant(Some("region-test-guest-a")), "amer");
        assert!(!remember_for(Some("region-test-guest-b"), "../x"));
        assert_eq!(of_tenant(Some("region-test-guest-b")), "apac");
    }

    #[test]
    fn rejects_foreign_or_odd_values() {
        for answer in [
            json!({}),
            json!({"error": "authz_http_401"}),
            json!({"chatServiceAfd": "https://evil.com/api/chatsvc/amer"}),
            json!({"chatServiceAfd": "http://teams.cloud.microsoft/api/chatsvc/amer"}),
            json!({"chatServiceAfd": "https://teams.cloud.microsoft/api/chatsvc/am/er"}),
            json!({"chatService": "https://amer.ng.msg.teams.microsoft.com.evil.com"}),
            json!({"chatService": "https://x.amer.ng.msg.teams.microsoft.com"}),
            json!({"region": "AMER"}),
            json!({"region": "../emea"}),
            json!({"region": ""}),
        ] {
            assert_eq!(region_from_answer(&answer), None, "{answer}");
        }
    }
}
