//! Page-level checks for the IndexedDB core: upgrades, stores, key ranges,
//! structured clone, transaction ordering, failures and reopening.

use veyra_engine::{LoadOptions, Page};

fn eval(page: &mut Page, script: &str) -> String {
    let value = page.js.eval_script(script).expect("script failed");
    page.js.to_string(&value).expect("string result")
}

fn pump(page: &mut Page) {
    page.run_event_loop_for(80);
}

fn page() -> Page {
    Page::load("veyra://newtab", LoadOptions::default())
}

#[test]
fn open_upgrades_from_zero_and_creates_a_store() {
    let mut page = page();
    eval(
        &mut page,
        r#"
        window.__idb = { open: false, old: null, next: null, names: null, version: null, complete: false, order: [] };
        var req = indexedDB.open('upgrade-db', 1);
        req.onupgradeneeded = function (e) {
            window.__idb.old = e.oldVersion;
            window.__idb.next = e.newVersion;
            var db = e.target.result;
            db.createObjectStore('items', { keyPath: 'id', autoIncrement: true });
            window.__idb.names = [db.objectStoreNames.length, db.objectStoreNames.contains('items')];
            e.target.transaction.oncomplete = function () { window.__idb.complete = true; };
        };
        req.onsuccess = function (e) {
            window.__idb.open = true;
            window.__idb.version = e.target.result.version;
        };
        req.onerror = function (e) { window.__idb.error = e.target.error.name; };
        "#,
    );
    let before = eval(&mut page, "String(window.__idb.open)");
    assert_eq!(before, "false", "open must not succeed synchronously");
    pump(&mut page);
    let out = eval(
        &mut page,
        "JSON.stringify([window.__idb.old, window.__idb.next, window.__idb.names, window.__idb.version, window.__idb.open, window.__idb.complete])",
    );
    assert_eq!(
        out, r#"[0,1,[1,true],1,true,true]"#,
        "upgrade from 0 to 1, store creation and transaction completion"
    );
}

#[test]
fn put_get_round_trips_structured_clone_values() {
    let mut page = page();
    eval(
        &mut page,
        r#"
        window.__clone = { ready: false };
        var req = indexedDB.open('clone-db', 1);
        req.onupgradeneeded = function (e) {
            e.target.result.createObjectStore('rows', { keyPath: 'id', autoIncrement: true });
        };
        req.onsuccess = function (e) {
            var db = e.target.result;
            var tx = db.transaction('rows', 'readwrite');
            tx.objectStore('rows').put({
                name: 'test',
                tags: ['a', 'b'],
                nested: { n: 7 },
                when: new Date(1234567890),
                buf: new Uint8Array([7, 8, 9]).buffer
            });
            tx.oncomplete = function () {
                var read = db.transaction('rows').objectStore('rows').get(1);
                read.onsuccess = function () {
                    var v = read.result;
                    window.__clone = {
                        ready: true,
                        name: v.name,
                        tags: v.tags.join(','),
                        n: v.nested.n,
                        date: v.when instanceof Date && v.when.getTime(),
                        bytes: [new Uint8Array(v.buf)[0], v.buf.byteLength]
                    };
                };
            };
        };
        "#,
    );
    pump(&mut page);
    let out = eval(
        &mut page,
        "JSON.stringify([window.__clone.ready, window.__clone.name, window.__clone.tags, window.__clone.n, window.__clone.date, window.__clone.bytes])",
    );
    assert_eq!(
        out, r#"[true,"test","a,b",7,1234567890,[7,3]]"#,
        "structured clone round trip"
    );
}

#[test]
fn getall_uses_the_spec_key_order() {
    let mut page = page();
    eval(
        &mut page,
        r#"
        window.__order = null;
        var req = indexedDB.open('order-db', 1);
        req.onupgradeneeded = function (e) {
            e.target.result.createObjectStore('k');
        };
        req.onsuccess = function (e) {
            var db = e.target.result;
            var tx = db.transaction('k', 'readwrite');
            var s = tx.objectStore('k');
            s.put('string-b', 'b');
            s.put('number-10', 10);
            s.put('string-a', 'a');
            s.put('number-2', 2);
            s.put('date', new Date(5000));
            s.put('array', [1, 2]);
            s.put('number-1', 1);
            tx.oncomplete = function () {
                db.transaction('k').objectStore('k').getAll().onsuccess = function (e) {
                    window.__order = e.target.result;
                };
            };
        };
        "#,
    );
    pump(&mut page);
    let out = eval(&mut page, "JSON.stringify(window.__order)");
    assert_eq!(
        out, r#"["number-1","number-2","number-10","date","string-a","string-b","array"]"#,
        "numbers, dates, strings and arrays sort in spec order"
    );
}

#[test]
fn delete_count_and_key_ranges() {
    let mut page = page();
    eval(
        &mut page,
        r#"
        window.__range = null;
        var req = indexedDB.open('range-db', 1);
        req.onupgradeneeded = function (e) { e.target.result.createObjectStore('n'); };
        req.onsuccess = function (e) {
            var db = e.target.result;
            var tx = db.transaction('n', 'readwrite');
            var s = tx.objectStore('n');
            [1, 2, 3, 4, 5].forEach(function (n) { s.put('v' + n, n); });
            tx.oncomplete = function () {
                var tx2 = db.transaction('n', 'readwrite');
                var s2 = tx2.objectStore('n');
                s2.delete(2);
                tx2.oncomplete = function () {
                    var tx3 = db.transaction('n');
                    var s3 = tx3.objectStore('n');
                    var count = s3.count();
                    var bound = s3.getAll(IDBKeyRange.bound(3, 5));
                    var lower = s3.count(IDBKeyRange.lowerBound(4));
                    tx3.oncomplete = function () {
                        var tx4 = db.transaction('n', 'readwrite');
                        tx4.objectStore('n').clear();
                        tx4.oncomplete = function () {
                            db.transaction('n').objectStore('n').count().onsuccess = function (e) {
                                window.__range = [count.result, bound.result, lower.result, e.target.result];
                            };
                        };
                    };
                };
            };
        };
        "#,
    );
    pump(&mut page);
    let out = eval(&mut page, "JSON.stringify(window.__range)");
    assert_eq!(
        out, r#"[4,["v3","v4","v5"],2,0]"#,
        "delete, count, range queries and clear"
    );
}

#[test]
fn duplicate_add_aborts_the_transaction_and_reports_its_error() {
    let mut page = page();
    eval(
        &mut page,
        r#"
        window.__fail = { log: [] };
        var req = indexedDB.open('fail-db', 1);
        req.onupgradeneeded = function (e) {
            e.target.result.createObjectStore('s', { keyPath: 'id' });
        };
        req.onsuccess = function (e) {
            var db = e.target.result;
            var tx = db.transaction('s', 'readwrite');
            var s = tx.objectStore('s');
            var first = s.add({ id: 1, v: 'one' });
            first.onsuccess = function () { window.__fail.log.push('first:success'); };
            var second = s.add({ id: 1, v: 'two' });
            second.onsuccess = function () { window.__fail.log.push('second:success'); };
            second.onerror = function (e) {
                window.__fail.requestError = e.target.error.name;
                window.__fail.log.push('second:error');
                e.preventDefault();
            };
            tx.onerror = function () { window.__fail.log.push('tx:error'); };
            tx.onabort = function () { window.__fail.log.push('tx:abort'); };
            tx.oncomplete = function () { window.__fail.log.push('tx:complete'); };
        };
        "#,
    );
    pump(&mut page);
    let out = eval(
        &mut page,
        "JSON.stringify([window.__fail.requestError, window.__fail.log])",
    );
    assert_eq!(
        out, r#"["ConstraintError",["first:success","second:error","tx:error","tx:abort"]]"#,
        "failing add aborts instead of completing"
    );
}

#[test]
fn reopening_keeps_data_in_the_page_session() {
    let mut page = page();
    eval(
        &mut page,
        r#"
        window.__reopen = null;
        var req = indexedDB.open('reopen-db', 1);
        req.onupgradeneeded = function (e) {
            e.target.result.createObjectStore('kv');
        };
        req.onsuccess = function (e) {
            var db = e.target.result;
            var tx = db.transaction('kv', 'readwrite');
            tx.objectStore('kv').put('kept', 'key');
            tx.oncomplete = function () {
                db.close();
                var again = indexedDB.open('reopen-db', 1);
                again.onsuccess = function (e2) {
                    var db2 = e2.target.result;
                    var read = db2.transaction('kv').objectStore('kv').get('key');
                    read.onsuccess = function () {
                        window.__reopen = [db2.version, read.result];
                    };
                };
            };
        };
        "#,
    );
    pump(&mut page);
    let out = eval(&mut page, "JSON.stringify(window.__reopen)");
    assert_eq!(out, r#"[1,"kept"]"#, "reopen in the same page keeps records");
}
