//! Chrome Web Store and AMO URL shapes and the update manifest parser.
//!
//! No network code lives here: the engine fetches the URL with its own HTTP
//! client and hands the bytes back to `install_crx`/`install_xpi`.

/// Chrome's update service. The install path is the same endpoint Chrome
/// itself uses; `response=redirect` makes it return the CRX body.
pub const CHROME_UPDATE_BASE: &str = "https://clients2.google.com/service/update2/crx";

pub const CHROME_PRODUCT_VERSION: &str = "140.0.0.0";

/// Build the `update2/crx` install URL for a 32-character extension ID.
fn update_query(id: &str) -> String {
    // The full client shape matters: a bare `prodversion=...&x=id%3D...` query
    // gets 204 for extensions whose manifest requires a newer Chrome, while
    // Chrome's own parameters return the CRX. Keep them in Chrome's order.
    format!(
        "os=linux&arch=x86_64&os_arch=x86_64&nacl_arch=x86-64\
         &prod=chromiumcrx&prodchannel=unknown&prodversion={CHROME_PRODUCT_VERSION}\
         &lang=en-US"
    )
}

pub fn webstore_crx_url(id: &str) -> String {
    format!(
        "{CHROME_UPDATE_BASE}?response=redirect&{}&acceptformat=crx3\
         &x=id%3D{id}%26installsource%3Dondemand%26uc",
        update_query(id)
    )
}

/// Build an update-check URL for an installed version. Without
/// `response=redirect` the service answers with an update manifest XML.
pub fn webstore_update_url(id: &str, installed_version: &str) -> String {
    format!(
        "{CHROME_UPDATE_BASE}?{}&acceptformat=crx3\
         &x=id%3D{id}%26v%3D{installed_version}%26uc",
        update_query(id)
    )
}

/// Numeric-aware version comparison (`1.10` is newer than `1.9`).
pub fn version_newer(candidate: &str, installed: &str) -> bool {
    let parts = |v: &str| -> Vec<u64> {
        v.split(|c: char| !c.is_ascii_digit())
            .filter(|p| !p.is_empty())
            .map(|p| p.parse().unwrap_or(0))
            .collect()
    };
    let a = parts(candidate);
    let b = parts(installed);
    for i in 0..a.len().max(b.len()) {
        let x = a.get(i).copied().unwrap_or(0);
        let y = b.get(i).copied().unwrap_or(0);
        if x != y {
            return x > y;
        }
    }
    false
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct UpdateCheck {
    pub status: String,
    pub version: Option<String>,
    pub codebase: Option<String>,
}

fn attr<'a>(element: &'a str, name: &str) -> Option<&'a str> {
    let needle = format!("{name}=\"");
    let start = element.find(&needle)? + needle.len();
    let rest = &element[start..];
    let end = rest.find('"')?;
    Some(&rest[..end])
}

/// Parse the `<updatecheck …>` element of a Chrome update manifest. Only the
/// attributes this engine acts on are read; unknown elements are ignored.
pub fn parse_update_manifest(xml: &str) -> UpdateCheck {
    let Some(start) = xml.find("<updatecheck") else {
        return UpdateCheck::default();
    };
    let rest = &xml[start..];
    let end = rest.find('>').unwrap_or(rest.len());
    let element = &rest[..end];
    UpdateCheck {
        status: attr(element, "status").unwrap_or("").to_string(),
        version: attr(element, "version").map(|v| v.to_string()),
        codebase: attr(element, "codebase").map(|v| v.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn webstore_urls_use_the_update2_endpoint_and_the_id() {
        let id = "abcdefghijklmnopabcdefghijklmnop";
        let url = webstore_crx_url(id);
        assert!(url.starts_with(CHROME_UPDATE_BASE));
        assert!(url.contains("response=redirect"));
        assert!(url.contains(&format!("x=id%3D{id}%26installsource%3Dondemand%26uc")));
        assert!(url.contains("acceptformat=crx3"));
        let check = webstore_update_url(id, "1.2.3");
        assert!(check.contains("x=id%3D"));
        assert!(check.contains("%26v%3D1.2.3"));
    }

    #[test]
    fn update_manifest_attributes_are_parsed() {
        let xml = r#"<?xml version="1.0"?><gupdate xmlns="http://www.google.com/update2/response" protocol="2.0">
          <app appid="abc"><updatecheck status="ok" version="2.1.0" codebase="https://example.test/x.crx"/></app>
        </gupdate>"#;
        let check = parse_update_manifest(xml);
        assert_eq!(check.status, "ok");
        assert_eq!(check.version.as_deref(), Some("2.1.0"));
        assert_eq!(check.codebase.as_deref(), Some("https://example.test/x.crx"));
    }

    #[test]
    fn versions_compare_numerically() {
        assert!(version_newer("2.0", "1.9.9"));
        assert!(version_newer("1.10", "1.9"));
        assert!(!version_newer("1.0", "1.0"));
        assert!(!version_newer("0.9", "1.0"));
    }

    #[test]
    fn an_update_manifest_without_an_update_is_not_ok() {
        let check = parse_update_manifest(r#"<gupdate><app><updatecheck status="noupdate"/></app></gupdate>"#);
        assert_eq!(check.status, "noupdate");
        assert!(check.version.is_none());
    }
}
