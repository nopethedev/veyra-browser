//! Computed-style serialization for `object-fit` / `object-position`.

use veyra_engine::{LoadOptions, Page};

fn eval(page: &mut Page, script: &str) -> String {
    let value = page.js.eval_script(script).expect("script failed");
    page.js.to_string(&value).expect("result is a string")
}


#[test]
fn computed_object_fit_and_position_serialize() {
    let mut page = Page::load("veyra://newtab", LoadOptions::default());
    let _ = eval(
        &mut page,
        r#"(function(){
            var st=document.createElement('style');
            st.textContent='video{width:100px;height:100px} .a{object-fit:cover;object-position:right 10px bottom 20px} .b{object-fit:scale-down;object-position:left 10px top} .c{object-fit:none;object-position:center bottom 20px} .d{object-position:left 10% top 20%}';
            document.head.appendChild(st);
            ['a','b','c','d'].forEach(function(c){var d=document.createElement('div');d.className=c;document.body.appendChild(d);});
            var v=document.createElement('video');v.id='v';document.body.appendChild(v);
            return 'ok';})()"#,
    );
    page.run_event_loop_for(50);
    let out = eval(
        &mut page,
        r#"(function(){
            function cs(sel,prop){return getComputedStyle(document.querySelector(sel))[prop];}
            var out={
                vFit:cs('#v','objectFit'), vPos:cs('#v','objectPosition'),
                aFit:cs('.a','objectFit'), aPos:cs('.a','objectPosition'),
                bFit:cs('.b','objectFit'), bPos:cs('.b','objectPosition'),
                cFit:cs('.c','objectFit'), cPos:cs('.c','objectPosition'),
                dPos:cs('.d','objectPosition')
            };
            var div=document.querySelector('.a');
            div.style.objectFit='contain';
            out.inline=div.style.objectFit;
            div.style.objectPosition='left 5px top 6px';
            out.inlinePos=div.style.objectPosition;
            return JSON.stringify(out);})()"#,
    );
    for needle in [
        r#""vFit":"contain""#,
        r#""vPos":"50% 50%""#,
        r#""aFit":"cover""#,
        r#""aPos":"calc(-10px + 100%) calc(-20px + 100%)""#,
        r#""bFit":"scale-down""#,
        r#""bPos":"10px 0%""#,
        r#""cFit":"none""#,
        r#""cPos":"50% calc(-20px + 100%)""#,
        r#""dPos":"10% 20%""#,
        r#""inline":"contain""#,
        r#""inlinePos":"left 5px top 6px""#,
    ] {
        assert!(out.contains(needle), "missing {needle}: {out}");
    }
}
