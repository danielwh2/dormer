//! What ordinary pages do: change their own content, wait for load, use common properties.
use super::*;

fn page_with(html: &str) -> EngineState {
    let mut e = EngineState::new();
    e.call(
        "preview_open",
        &json!({"url":"about:blank","clock":"manual"}),
    );
    let setup = format!("document.body.innerHTML = {}", json!(html));
    assert!(e.call("preview_evaluate", &json!({"expression":setup}))["error"].is_null());
    e
}

/// Run each step as its own turn and return the last value.
fn turns(e: &mut EngineState, steps: &[&str]) -> Value {
    let mut last = Value::Null;
    for step in steps {
        let code = format!("(() => {{ {step} }})()");
        let r = e.call("preview_evaluate", &json!({"expression":code}));
        assert!(r["error"].is_null(), "{step}: {r}");
        last = r["value"].clone();
    }
    last
}

/// A local site in a temporary folder. The folder goes when this does.
struct Site(std::path::PathBuf, EngineState);

impl Site {
    fn open(name: &str, files: &[(&str, &str)]) -> (Self, Value) {
        let root = std::env::temp_dir().join(format!("dormer-{name}-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        for (file, text) in files {
            std::fs::write(root.join(file), text).unwrap();
        }
        let mut e = EngineState::new();
        let opened = e.call(
            "preview_open",
            &json!({"url":"kit://app/index.html","root":root,"clock":"manual"}),
        );
        (Self(root, e), opened)
    }
}

impl Drop for Site {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn step(e: &mut EngineState, ms: f64) -> Value {
    e.call("clock_step", &json!({"mode":"manual","deltaMs":ms}))
}

const WIDTHS: &str =
    "return [...document.getElementById('c').children].map(n => n.getBoundingClientRect().width)";

#[test]
fn markup_set_by_a_script_survives_other_changes_in_the_same_turn() {
    let list = "const l = document.getElementById('l') || document.createElement('ul'); l.id = 'l'; l.innerHTML = '<li>one</li><li>two</li>'; const li = document.createElement('li'); li.textContent = 'three';";
    let read = "return document.getElementById('l').textContent";
    for (change, text) in [
        ("l.appendChild(li)", "onetwothree"),
        ("l.insertBefore(li, l.firstChild)", "threeonetwo"),
        ("l.prepend(li)", "threeonetwo"),
        ("l.append('x')", "onetwox"),
        ("l.removeChild(l.firstChild)", "two"),
        ("l.lastChild.remove()", "one"),
        ("l.firstChild.textContent = 'uno'", "unotwo"),
        ("l.children[1].setAttribute('class', 'x')", "onetwo"),
        ("l.replaceChildren(li)", "three"),
        ("l.textContent = ''; l.appendChild(li)", "three"),
        ("l.innerHTML += '<li>3</li>'", "onetwo3"),
    ] {
        // Reads in the same turn see the markup, then the commit keeps it.
        let seen = format!("{list} const seen = [l.textContent, l.children.length, l.firstChild.localName]; {change}; return [seen, l.textContent]");
        let mut e = page_with("<ul id=l></ul>");
        assert_eq!(
            turns(&mut e, &[&seen]),
            json!([["onetwo", 2, "li"], text]),
            "{change}"
        );
        assert_eq!(turns(&mut e, &[read]), text, "{change}");
        // The same on a list that is not in the page yet.
        let mut e = page_with("<p></p>");
        let detached = format!("{list} {change}; document.body.appendChild(l)");
        assert_eq!(turns(&mut e, &[&detached, read]), text, "detached {change}");
    }
}

#[test]
fn a_reattached_element_never_writes_to_another_element() {
    let mut e = page_with("<div id=p><i>A</i><b>B</b></div><div id=q></div>");
    let html = turns(
        &mut e,
        &[
            "globalThis.K = document.getElementById('p').children[0]; K.remove()",
            "const n = document.createElement('i'); n.textContent = 'NEW'; document.getElementById('p').appendChild(n)",
            "document.getElementById('q').appendChild(K); K.textContent = 'K2'; K.setAttribute('data-k', '1'); K.style.color = 'red'",
            "return document.body.innerHTML",
        ],
    );
    assert_eq!(
        html,
        r#"<div id="p"><b>B</b><i>NEW</i></div><div id="q"><i data-k="1" style="color:red">K2</i></div>"#
    );
    // A removed element has no place on the page until it is back.
    let mut e = page_with("<div id=p><i id=k>A</i></div>");
    let detached = turns(
        &mut e,
        &[
            "globalThis.K = document.getElementById('k'); K.remove()",
            "const b = K.getBoundingClientRect(); K.textContent = 'gone'; return [b.width, b.height, document.body.textContent]",
        ],
    );
    assert_eq!(detached, json!([0, 0, ""]));
}

/// The engine's tree below `id`, written the way `SHAPE` writes the script's.
fn shape(dom: &DomArena, id: NodeId, out: &mut String) {
    let mut text = String::new();
    for &child in dom.nodes[id].children.iter().chain([&usize::MAX]) {
        let run = match dom.nodes.get(child).map(|n| &n.kind) {
            Some(NodeKind::Text(t)) => {
                text.push_str(t);
                continue;
            }
            _ => std::mem::take(&mut text),
        };
        if !run.is_empty() {
            out.push_str(&json!(run).to_string());
        }
        let Some(tag) = dom.tag_name(child) else {
            continue;
        };
        out.push_str(&format!("<{tag} {}>", json!(dom.attrs(child))));
        shape(dom, child, out);
        out.push_str(&format!("</{tag}>"));
    }
}

const SHAPE: &str = "globalThis.shape = node => { let out = '', text = ''; for (const child of [...node.childNodes, null]) { if (child?.nodeType === 3) { text += child.data; continue; } if (text) out += JSON.stringify(text); text = ''; if (!child) break; const attrs = {}; for (const name of child.getAttributeNames().sort()) attrs[name] = child.getAttribute(name); out += '<' + child.localName + ' ' + JSON.stringify(attrs) + '>' + shape(child) + '</' + child.localName + '>'; } return out; }";

// Every element the script ever made stays in `pool`, so later turns reuse removed ones.
const CHANGE: &str = "const root = document.getElementById('root'), before = shape(root);
  const rand = n => Math.floor(Math.random() * n), pick = list => list[rand(list.length)];
  for (let i = 1 + rand(6); i--;) {
    const node = pick(pool), target = pick([root, ...pool]), n = rand(1000);
    switch (rand(14)) {
      case 0: case 1: { const el = document.createElement(pick(['div','p','span','b','i'])); if (rand(2)) el.id = 'n' + n; if (rand(2)) el.textContent = 't' + n; pool.push(el); target.appendChild(el); break; }
      case 2: case 3: if (!node.contains(target)) target.insertBefore(node, pick([null, ...target.childNodes])); break;
      case 4: node.remove(); break;
      case 5: node.textContent = rand(3) ? 't' + n : ''; break;
      case 6: if (rand(3)) node.setAttribute('data-n', n); else node.removeAttribute('data-n'); break;
      case 7: node.innerHTML = '<u>h' + n + '</u>' + (rand(2) ? 'x' : '<s></s>'); if (rand(2)) pool.push(node.firstChild); break;
      case 8: node.append('a' + n, 'b'); break;
      case 10: node.className = 'item' + n; node.id = 'n' + n; break;
      case 11: if (node.parentNode) node.replaceWith(node); break;
      case 12: if (!node.contains(target)) target.replaceChildren(node,node); break;
      case 13: node.style.setProperty('--Size', n+'px'); break;
      case 9: node.style.width = n + 'px'; if (rand(2)) node.style.height = '2px'; break;
    }
  }
  return [before, shape(root)];";

#[test]
fn random_page_changes_leave_the_script_and_engine_trees_equal() {
    for seed in 0..4 {
        let mut e = page_with("<main id=root><p>first</p><div><i>a</i><b>b</b></div></main>");
        let start = format!("{SHAPE}; for (let i = {seed} * 7; i--;) Math.random(); globalThis.pool = [...document.getElementById('root').children]");
        turns(&mut e, &[&start]);
        let engine = |e: &EngineState| {
            let dom = &e.tabs["default"].dom;
            let mut out = String::new();
            shape(dom, dom.find_first_tag("main").unwrap(), &mut out);
            out
        };
        for turn in 0..80 {
            let committed = engine(&e);
            let seen = turns(&mut e, &[CHANGE]);
            let at = format!("seed {seed} turn {turn}");
            assert_eq!(seen[0], committed, "{at}: the script's copy after a commit");
            assert_eq!(seen[1], engine(&e), "{at}: the engine after the change");
        }
        let fork = e.call("tab_fork", &json!({"newTabId":"fork"}));
        assert!(fork["error"].is_null(), "seed {seed}: {fork}");
    }
}

#[test]
fn transitions_follow_elements_when_siblings_are_added() {
    let page = "<style>#c div{height:10px;transition:width 1s linear}</style><div id=c><div id=a style=\"width:100px\">a</div><div id=b style=\"width:300px\"><i>b</i></div></div>";
    let new =
        "const n = document.createElement('div'); n.style.width = '50px'; n.textContent = 'n';";
    let c = "const c = document.getElementById('c');";
    // A new box takes its own size at once and moves nothing else.
    for (add, widths) in [
        ("c.prepend(n)", json!([50, 100, 300])),
        ("c.insertBefore(n, c.children[1])", json!([100, 50, 300])),
        ("c.appendChild(n)", json!([100, 300, 50])),
        ("c.children[0].remove(); c.appendChild(n)", json!([300, 50])),
        ("c.textContent = ''; c.appendChild(n)", json!([50])),
    ] {
        let mut e = page_with(page);
        assert_eq!(
            turns(&mut e, &[&format!("{c}{new}{add}"), WIDTHS]),
            widths,
            "{add}"
        );
    }
    // A running transition carries on through added, removed and reordered siblings.
    for change in [
        "c.appendChild(n)",
        "c.prepend(n)",
        "c.children[1].remove()",
        "c.appendChild(c.children[0])",
        "document.body.appendChild(c.children[1])",
    ] {
        let mut e = page_with(page);
        turns(
            &mut e,
            &["document.getElementById('a').style.width = '300px'"],
        );
        step(&mut e, 500.0);
        let width = "return document.getElementById('a').getBoundingClientRect().width";
        assert_eq!(turns(&mut e, &[width]), 200, "{change}");
        turns(&mut e, &[&format!("{c}{new}{change}")]);
        step(&mut e, 100.0);
        assert_eq!(turns(&mut e, &[width]), 220, "{change}");
        let fork = e.call("tab_fork", &json!({"newTabId":"fork"}));
        assert!(fork["error"].is_null(), "{change}: {fork}");
    }
}

#[test]
fn a_zero_delay_timer_loop_advances_like_a_browser() {
    for start in [
        "globalThis.n = 0; const f = () => { n++; setTimeout(f, 0); }; f()",
        "globalThis.n = 0; (async () => { for (;;) { n++; await new Promise(r => setTimeout(r, 0)); } })()",
        "globalThis.n = 0; setInterval(() => n++, 0)",
    ] {
        let mut e = page_with("<p></p>");
        turns(&mut e, &[start]);
        let stepped = step(&mut e, 16.0);
        assert!(stepped["error"].is_null(), "{start}: {stepped}");
        // Five quick turns, then one every 4 ms.
        let n = turns(&mut e, &["return n"]).as_u64().unwrap();
        assert!((7..=10).contains(&n), "{start}: ran {n} times");
        assert!(step(&mut e, 1000.0)["error"].is_null(), "{start}");
        let fork = e.call("tab_fork", &json!({"newTabId":"fork"}));
        assert!(fork["error"].is_null(), "{start}: {fork}");
    }
}

#[test]
fn timers_pass_their_extra_arguments() {
    let mut e = page_with("<p></p>");
    turns(&mut e, &["globalThis.got = []; setTimeout((a, b) => got.push(a, b), 0, 1, 2); const id = setInterval(x => { got.push(x); clearInterval(id); }, 5, 'i'); setTimeout('got.push(\"code\")', 1)"]);
    step(&mut e, 16.0);
    assert_eq!(turns(&mut e, &["return got"]), json!([1, 2, "code", "i"]));
}

#[test]
fn classic_scripts_run_in_sloppy_mode_and_modules_stay_strict() {
    let (mut site, opened) = Site::open(
        "sloppy",
        &[(
            "index.html",
            "<body><script>counter = 1; function f() { return this === window; } var loose = f();</script><p>hi</p>",
        )],
    );
    assert!(opened["error"].is_null(), "{opened}");
    assert_eq!(
        turns(&mut site.1, &["return [counter, loose, window.counter]"]),
        json!([1, true, 1])
    );
    let (_site, strict) = Site::open(
        "directive",
        &[("index.html", "<script>'use strict'; counter = 1</script>")],
    );
    assert!(
        strict["error"]
            .as_str()
            .is_some_and(|e| e.contains("counter")),
        "{strict}"
    );
    let (_site, opened) = Site::open(
        "strict",
        &[(
            "index.html",
            "<body><script type=module>counter = 1</script>",
        )],
    );
    assert!(
        opened["error"]
            .as_str()
            .is_some_and(|e| e.contains("counter")),
        "{opened}"
    );
}

#[test]
fn pages_receive_dom_content_loaded_and_load() {
    let (mut site, opened) = Site::open(
        "load",
        &[(
            "index.html",
            "<body onload=\"seen.push('body')\"><script>var seen = [document.readyState];
              document.addEventListener('DOMContentLoaded', e => seen.push('dcl ' + document.readyState + ' ' + (e.target === document)));
              window.addEventListener('DOMContentLoaded', () => seen.push('dcl window'));
              window.addEventListener('load', () => { seen.push('load ' + document.readyState); document.body.appendChild(document.createElement('i')); });
              document.addEventListener('load', () => seen.push('never'));</script><p>x</p>
              <script type=module>seen.push('module')</script>",
        )],
    );
    assert!(opened["error"].is_null(), "{opened}");
    let e = &mut site.1;
    assert_eq!(
        turns(
            e,
            &["return [seen, document.readyState, document.getElementsByTagName('i').length]"]
        ),
        json!([
            [
                "loading",
                "module",
                "dcl interactive true",
                "dcl window",
                "load complete",
                "body"
            ],
            "complete",
            1
        ])
    );
    let fork = e.call("tab_fork", &json!({"newTabId":"fork"}));
    assert!(fork["error"].is_null(), "{fork}");
    // A page without scripts is complete too.
    let mut e = page_with("<p></p>");
    assert_eq!(turns(&mut e, &["return document.readyState"]), "complete");
}

#[test]
fn common_element_properties_reach_the_page() {
    let mut e = page_with("<div id=a></div><div id=b></div><button id=c>go</button><div id=d>d</div><img id=i><textarea id=t>hello</textarea><input id=n value=v><select id=s><option value=1>one<option selected>two</select><input id=k type=checkbox>");
    let set = "const el = id => document.getElementById(id);
      el('a').style.cssText = 'width:50px; height:7px';
      el('b').style = 'width:70px';
      el('c').disabled = true; el('d').hidden = true; el('i').alt = 'pic'; el('k').checked = true;
      el('n').placeholder = 'name'; el('n').type = 'email';
      return [el('a').getAttribute('style'), el('a').style.cssText, el('a').style.height, el('b').getAttribute('style'), el('b').style.width,
        el('c').disabled, el('c').getAttribute('disabled'), el('d').hidden, el('i').alt, el('t').value, el('n').value, el('s').value, el('k').checked, el('n').type]";
    assert_eq!(
        turns(&mut e, &[set]),
        json!([
            "width:50px; height:7px",
            "width:50px; height:7px",
            "7px",
            "width:70px",
            "70px",
            true,
            "",
            true,
            "pic",
            "hello",
            "v",
            "two",
            true,
            "email"
        ])
    );
    let read = "const box = id => document.getElementById(id).getBoundingClientRect();
      return [box('a').width, box('a').height, box('b').width, box('d').height, document.getElementById('n').getAttribute('placeholder')]";
    assert_eq!(turns(&mut e, &[read]), json!([50, 7, 70, 0, "name"]));
    let dom = &e.tabs["default"].dom;
    assert_eq!(
        dom.attr(dom.find_first_tag("button").unwrap(), "disabled"),
        Some("")
    );
    let back = "const el = id => document.getElementById(id); el('c').disabled = false; el('d').hidden = false; el('t').value = 'typed';
      return [el('c').hasAttribute('disabled'), el('d').hasAttribute('hidden'), el('t').value]";
    assert_eq!(turns(&mut e, &[back]), json!([false, false, "typed"]));
}

#[test]
fn an_image_shows_its_new_source() {
    let (mut site, _) = Site::open("img", &[]);
    image::RgbaImage::new(2, 1)
        .save(site.0.join("a.png"))
        .unwrap();
    image::RgbaImage::new(1, 2)
        .save(site.0.join("b.png"))
        .unwrap();
    std::fs::write(site.0.join("index.html"), "<body><img id=i src=a.png>").unwrap();
    let root = site.0.clone();
    let e = &mut site.1;
    let opened = e.call(
        "preview_open",
        &json!({"url":"kit://app/index.html","root":root,"clock":"manual"}),
    );
    assert!(opened["error"].is_null(), "{opened}");
    let size = "const b = document.getElementById('i').getBoundingClientRect(); return [b.width, b.height]";
    assert_eq!(turns(e, &[size]), json!([2, 1]));
    let swap = "const i = document.getElementById('i'); i.src = 'b.png'; return [i.getAttribute('src'), i.src]";
    assert_eq!(turns(e, &[swap]), json!(["b.png", "kit://app/b.png"]));
    assert_eq!(turns(e, &[size]), json!([1, 2]));
}

#[test]
fn removing_or_repointing_a_stylesheet_link_changes_the_page() {
    let files = [
        (
            "index.html",
            "<link id=k rel=stylesheet href=a.css><body><p id=w>x</p>",
        ),
        ("a.css", "#w{width:77px}"),
        ("b.css", "#w{width:99px}"),
    ];
    let width = "return document.getElementById('w').getBoundingClientRect().width";
    for (change, expected) in [
        ("document.getElementById('k').remove()", 1008),
        ("document.getElementById('k').href = 'b.css'", 99),
        ("document.getElementById('k').setAttribute('rel', 'none')", 1008),
        ("const l = document.createElement('link'); l.rel = 'stylesheet'; l.href = 'b.css'; document.head.appendChild(l)", 99),
        ("document.head.appendChild(document.createElement('meta'))", 77),
    ] {
        let (mut site, opened) = Site::open("link", &files);
        assert!(opened["error"].is_null(), "{opened}");
        let e = &mut site.1;
        assert_eq!(turns(e, &[width]), 77);
        assert_eq!(turns(e, &[change, width]), expected, "{change}");
        // A fork replays the change without reading the disk again.
        let fork = e.call("tab_fork", &json!({"newTabId":"fork"}));
        assert!(fork["error"].is_null(), "{change}: {fork}");
    }
    // A sheet that is not there names itself.
    let (mut site, _) = Site::open("link-missing", &files);
    let missing = site.1.call(
        "preview_evaluate",
        &json!({"expression":"document.getElementById('k').href = 'none.css'"}),
    );
    assert!(
        missing["error"]
            .as_str()
            .is_some_and(|e| e.contains("none.css")),
        "{missing}"
    );
}

#[test]
fn a_title_set_with_a_head_change_is_kept() {
    for change in [
        "document.title = 'New'; document.head.appendChild(document.createElement('meta'))",
        "document.head.appendChild(document.createElement('meta')); document.title = 'New'",
        "document.title = 'New'",
        "document.querySelector('title').textContent = 'New'",
    ] {
        let (mut site, _) = Site::open("title", &[("index.html", "<title>Old</title><body>")]);
        let e = &mut site.1;
        assert_eq!(
            turns(e, &[&format!("{change}; return document.title")]),
            "New",
            "{change}"
        );
        assert_eq!(turns(e, &["return document.title"]), "New", "{change}");
        assert_eq!(
            e.call("preview_status", &json!({}))["title"],
            "New",
            "{change}"
        );
    }
    // A page without a title element gets one.
    let mut e = page_with("<p></p>");
    turns(&mut e, &["document.title = 'Made'"]);
    assert_eq!(e.call("preview_status", &json!({}))["title"], "Made");
}

#[test]
fn descendant_selectors_try_every_ancestor() {
    for depth in 1..=8 {
        let nested = format!(
            "{}<p id=p>t</p>{}",
            "<div>".repeat(depth),
            "</div>".repeat(depth)
        );
        let mut e = page_with(&format!("<style>.x > div p{{width:55px}} .x > div > div + section i{{width:9px;display:block}}</style><div class=x><div>{nested}<section><b><i id=i>i</i></b></section></div></div>"));
        let read = "const w = id => document.getElementById(id).getBoundingClientRect().width;
          return [document.querySelectorAll('.x > div p').length, document.querySelector('.x > div > div + section i')?.id, w('p'), w('i')]";
        let changed = format!("document.body.appendChild(document.createElement('u')); {read}");
        for script in [read, &changed, read] {
            assert_eq!(
                turns(&mut e, &[script]),
                json!([1, "i", 55, 9]),
                "depth {depth}"
            );
        }
    }
}

#[test]
#[cfg(target_os = "macos")]
fn a_font_split_by_script_loads_its_latin_file() {
    let fonts = "/System/Library/Fonts/Supplemental";
    let (mut site, _) = Site::open("fonts", &[]);
    std::fs::copy(
        format!("{fonts}/Courier New.ttf"),
        site.0.join("cyrillic.ttf"),
    )
    .unwrap();
    std::fs::copy(format!("{fonts}/Arial.ttf"), site.0.join("latin.ttf")).unwrap();
    // The order a font host serves: other scripts first, Latin last.
    let css = "@font-face{font-family:'Split';src:url(cyrillic.ttf);unicode-range:U+0301,U+0400-045F,U+0490-0491,U+2116}
      @font-face{font-family:'Split';src:url(latin-ext.ttf);unicode-range:U+0100-02BA,U+02BD-02C5,U+1E00-1E9F}
      @font-face{font-family:'Split';src:url(latin.ttf);unicode-range:U+0000-00FF,U+0131,U+0152-0153,U+2000-206F}
      p{font-family:Split}";
    std::fs::write(
        site.0.join("index.html"),
        "<link rel=stylesheet href=fonts.css><p>text</p>",
    )
    .unwrap();
    let latin = std::fs::read(site.0.join("latin.ttf")).unwrap();
    let mut rules: Vec<_> = css.lines().collect();
    for _ in 0..3 {
        std::fs::write(site.0.join("fonts.css"), rules.join("\n")).unwrap();
        let opened = site.1.call(
            "preview_open",
            &json!({"url":"kit://app/index.html","root":site.0,"clock":"manual"}),
        );
        assert!(opened["error"].is_null(), "{opened}");
        let font = &site.1.tabs["default"].dom.fonts["split"];
        assert!(
            font.bytes[..] == latin[..],
            "loaded {} bytes",
            font.bytes.len()
        );
        site.1.call("preview_close", &json!({}));
        rules[..3].rotate_left(1);
    }
}

#[test]
fn scripts_can_use_everyday_dom_helpers() {
    let mut e = page_with(
        "<ul id=l><li class=a>one</li><li class=b>two <b>x</b></li></ul><p id=p>para</p>",
    );
    let build = "const l = document.getElementById('l'), [a, b] = l.children;
      const card = document.createElement('li'); card.innerHTML = '<span class=t></span><i>!</i>';
      card.querySelector('.t').textContent = 'three';
      const seen = [card.querySelectorAll('span, i').length, card.querySelector('li > i').matches('i'), card.querySelector('b')];
      const parts = document.createDocumentFragment(); parts.append(card, card.cloneNode(true)); l.appendChild(parts);
      a.insertAdjacentHTML('afterend', '<li class=n>new</li>'); a.insertAdjacentHTML('beforeend', '<u>u</u>');
      b.after('tail'); b.before(document.createElement('hr')); l.lastChild.replaceWith('end');
      return [seen, l.querySelectorAll('li').length, a.nextElementSibling.className, b.previousElementSibling.localName,
        l.firstElementChild === a, l.lastElementChild.textContent, l.childElementCount, parts.childNodes.length,
        b.querySelector('b').closest('ul') === l, b.closest('.b') === b, a.closest('p'), b.matches('ul > .b'),
        l.getElementsByClassName('n').length, document.getElementsByClassName('t').length, l.contains(card)]";
    assert_eq!(
        turns(&mut e, &[build]),
        json!([
            [2, true, null],
            4,
            "n",
            "hr",
            true,
            "three!",
            5,
            0,
            true,
            true,
            null,
            true,
            1,
            1,
            true
        ])
    );
    let read = "const l = document.getElementById('l'); return [l.textContent, l.querySelector('.n + hr + .b b').textContent, l.children.length]";
    assert_eq!(
        turns(&mut e, &[read]),
        json!(["oneunewtwo xtailthree!end", "x", 5])
    );
}

#[test]
fn text_a_script_puts_straight_into_a_table_row_is_laid_out() {
    let mut e = page_with(
        "<table style=\"border-collapse:collapse\"><tr id=r><td style=\"border:1px solid\">a</td>\
         <td style=\"border:1px solid\">b</td></tr></table>",
    );
    let loose =
        "const r = document.getElementById('r'); r.append('loose'); r.prepend('first'); return 1";
    let read = "return document.getElementById('r').childNodes.length";
    assert_eq!(turns(&mut e, &[loose, read]), json!(4));
}

#[test]
fn textarea_typing_appends_and_replays() {
    for mask in 0..8 {
        let mut e = page_with("<textarea id=q>start</textarea>");
        let mut expected = String::from("start");
        for (i, text) in [" café", "\n東京", "<b>&"].iter().enumerate() {
            let clear = mask & (1 << i) != 0;
            if clear {
                expected.clear();
            }
            expected.push_str(text);
            let action = json!({"action":"type","locator":"#q","text":text,"clear":clear});
            assert_eq!(e.call("preview_act", &action)["value"], true);
        }
        assert_eq!(
            e.call("tab_fork", &json!({"newTabId":"copy"}))["forkedFrom"],
            "default"
        );
        for tab in ["default", "copy"] {
            let r = e.call(
                "preview_evaluate",
                &json!({"expression":"document.querySelector('#q').value","tabId":tab}),
            );
            assert_eq!(r["value"], expected, "{mask}: {tab}");
        }
    }
}

#[test]
fn idle_tab_frame_survives_history_eviction() {
    let mut e = page_with("<p>Still here</p>");
    let old = e.call("scene_query", &json!({}))["sceneId"].clone();
    e.call(
        "preview_open",
        &json!({"tabId":"idle","url":"about:blank","clock":"manual"}),
    );
    let id = e.call("scene_query", &json!({"tabId":"idle"}))["sceneId"].clone();
    for _ in 0..=MAX_SCENES {
        assert!(step(&mut e, 1.)["error"].is_null());
        assert!(e.scenes.len() <= MAX_SCENES);
        assert!(e.frame(id.as_str().unwrap()).is_some());
    }
    let diff = json!({"fromSceneId":id,"toSceneId":id});
    assert_eq!(e.call("scene_diff", &diff)["changed"], false);
    assert!(e.call("scene_render", &json!({"sceneId":old}))["error"].is_string());
    e.call("preview_close", &json!({"tabId":"idle"}));
    assert!(e.call("scene_diff", &diff)["error"].is_string());
}

#[test]
fn body_load_without_script_and_frame_cancellation() {
    let (mut site, opened) = Site::open(
        "body-load",
        &[("index.html", r#"<body onload="document.title='ready'">"#)],
    );
    assert!(opened["error"].is_null(), "{opened}");
    let e = &mut site.1;
    assert_eq!(turns(e, &["return document.title"]), "ready");
    turns(
        e,
        &["requestAnimationFrame(() => {
        cancelAnimationFrame(other);
        requestAnimationFrame(() => document.title = 'next');
    });
    const other = requestAnimationFrame(() => document.title = 'cancelled')"],
    );
    step(e, 16.);
    assert_eq!(turns(e, &["return document.title"]), "ready");
    step(e, 16.);
    assert_eq!(turns(e, &["return document.title"]), "next");
}

#[test]
fn custom_properties_keep_their_case_across_turns() {
    let mut e = page_with("<div id=q style='--a:12px;width:var(--A,10px);height:var(--a)'></div>");
    let size =
        "const r=document.querySelector('#q').getBoundingClientRect(); return [r.width,r.height]";
    assert_eq!(
        turns(
            &mut e,
            &[
                "document.querySelector('#q').style.setProperty('--A','47px')",
                size
            ]
        ),
        json!([47, 12])
    );
    assert_eq!(
        turns(
            &mut e,
            &[
                "document.querySelector('#q').style.removeProperty('--A')",
                size
            ]
        ),
        json!([10, 12])
    );
}

#[test]
fn password_values_stay_out_of_snapshots_and_queries() {
    for kind in ["PASSWORD", "Password", "password"] {
        let mut e = page_with(&format!("<input type={kind} value='private-text'>"));
        for secret in ["private-text", "new-secret-東京", "longer-secret-1234"] {
            let write = format!("document.querySelector('input').value={}", json!(secret));
            assert_eq!(
                turns(
                    &mut e,
                    &[&write, "return document.querySelector('input').value"]
                ),
                secret
            );
            for tool in ["preview_snapshot", "scene_query"] {
                assert!(
                    !e.call(tool, &json!({})).to_string().contains(secret),
                    "{tool}: {kind}"
                );
            }
        }
    }
}

#[test]
fn split_clock_steps_preserve_timer_order_on_replay() {
    for seed in 0..12 {
        let mut e = page_with("<p></p>");
        let mut due = vec![];
        for i in 0..8 {
            due.push(((seed + i * i) % 5, i));
        }
        let delays: Vec<_> = due.iter().map(|(d, _)| *d as f64 / 8.).collect();
        turns(
            &mut e,
            &[&format!(
                "globalThis.fired = [];
            const timers = {}.map((d,i)=>setTimeout(n=>fired.push(n),d,i));
            clearTimeout(timers[{}]);",
                json!(delays),
                seed % 8
            )],
        );
        assert_eq!(
            e.call("tab_fork", &json!({"newTabId":"split"}))["forkedFrom"],
            "default"
        );
        let cut = (seed % 9) as f64 / 8.;
        for delta in [cut, 1. - cut] {
            let r = e.call(
                "clock_step",
                &json!({"tabId":"split","mode":"manual","deltaMs":delta}),
            );
            assert!(r["error"].is_null(), "{seed}: {r}");
        }
        assert_eq!(step(&mut e, 1.)["timersFired"], 7);
        due.sort();
        let order: Vec<_> = due
            .into_iter()
            .map(|(_, i)| i)
            .filter(|i| *i != seed % 8)
            .collect();
        for tab in ["default", "split"] {
            let r = e.call(
                "preview_evaluate",
                &json!({"tabId":tab,"expression":"fired"}),
            );
            assert_eq!(r["value"], json!(order), "{seed}: {tab}");
        }
    }
}

#[test]
fn each_equal_deadline_timer_gets_a_microtask_checkpoint() {
    for time in [0., 0.125, 1., 25.] {
        let mut e = page_with("<p></p>");
        turns(
            &mut e,
            &[&format!(
                "globalThis.log=[];
            setTimeout(()=>Promise.resolve().then(()=>log.push('microtask')),{time});
            setTimeout(()=>log.push('second'),{time});"
            )],
        );
        assert_eq!(step(&mut e, time)["timersFired"], 2);
        assert_eq!(
            turns(&mut e, &["return log"]),
            json!(["microtask", "second"])
        );
    }
}
