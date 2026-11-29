//! Shadow-root mode and re-entry contracts visible to page script.

use veyra_engine::{LoadOptions, Page};

#[test]
fn closed_root_is_null_and_duplicate_attach_throws() {
    let mut page = Page::load("veyra://newtab", LoadOptions::default());
    let result = page
        .js
        .eval_script(
            r#"
            (function () {
                const log = {};
                const openHost = document.createElement('div');
                const openRoot = openHost.attachShadow({ mode: 'open' });
                log.openSame = openHost.shadowRoot === openRoot;
                log.plainNull = document.createElement('div').shadowRoot === null;

                const closedHost = document.createElement('div');
                const closedRoot = closedHost.attachShadow({ mode: 'closed' });
                log.closedRootUsable = closedRoot !== null && typeof closedRoot.adoptedStyleSheets !== 'undefined';
                log.closedNull = closedHost.shadowRoot === null;

                try {
                    openHost.attachShadow({ mode: 'open' });
                    log.threw = false;
                } catch (e) {
                    log.threw = true;
                    log.name = e.name;
                    log.hasMessage = typeof e.message === 'string' && e.message.length > 0;
                }
                log.after = true;
                return JSON.stringify(log);
            })();
            "#,
        )
        .expect("shadow mode harness failed");
    let text = page.js.to_string(&result).expect("result is a string");
    assert_eq!(
        text,
        r#"{"openSame":true,"plainNull":true,"closedRootUsable":true,"closedNull":true,"threw":true,"name":"NotSupportedError","hasMessage":true,"after":true}"#
    );
}
