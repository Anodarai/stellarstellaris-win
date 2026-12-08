//! The Lua library's own tests (`tests/test_pdxscript.lua`, `test_pdxlexer.lua`,
//! `test_pdxast.lua`), and the Rust-only parts of the API. Unlike `oracle.rs` these need no Lua, so
//! they stay when the library is gone.

use pdxscript::ast::{self, Math, NodeKind, ValueType};
use pdxscript::lexer::{self, Lexer, Profile};
use pdxscript::{
    compare_versions, parse, quoted, unescape, Block, Builder, Document, Entry, Op, Token, Value,
};
use std::cmp::Ordering;

fn doc(text: &str) -> Document {
    parse(text, "t.txt").unwrap_or_else(|e| panic!("{text:?}: {e}"))
}

fn error(text: &str) -> String {
    match parse(text, "t.txt") {
        Ok(_) => panic!("expected an error for {text:?}"),
        Err(e) => e.to_string(),
    }
}

/// A compact picture of a block, as the Lua tests': `key op value`, quoted tokens in `""`, blocks
/// as `{...}` (`type{...}` when typed), conditions as `[[NAME]...]`.
fn show(block: Block<'_>) -> String {
    fn token(t: Token<'_>) -> String {
        let s = t.to_str_lossy();
        if t.quoted {
            format!("\"{s}\"")
        } else {
            s.into_owned()
        }
    }
    fn braces(b: Block<'_>) -> String {
        let tag = String::from_utf8_lossy(b.tag().unwrap_or_default()).into_owned();
        format!("{tag}{{{}}}", show(b))
    }
    let parts: Vec<String> = block
        .iter()
        .map(|e| match e {
            Entry::Statement(s) => {
                let value = match s.value {
                    Value::Token(t) => token(t),
                    Value::Block(b) => braces(b),
                };
                format!("{}{}{value}", token(s.key), s.op.as_str())
            }
            Entry::Token(t) => token(t),
            Entry::Block(b) => braces(b),
            Entry::Condition(c) => format!(
                "[[{}{}]{}]",
                if c.negated { "!" } else { "" },
                String::from_utf8_lossy(c.param),
                show(c.body)
            ),
        })
        .collect();
    parts.join(" ")
}

fn shown(text: &str) -> String {
    show(doc(text).root())
}

fn block_at(b: Block<'_>, i: usize) -> Block<'_> {
    match b.get(i).expect("an entry") {
        Entry::Statement(s) => s.value.block().expect("a block value"),
        Entry::Block(b) => b,
        Entry::Condition(c) => c.body,
        Entry::Token(t) => panic!("a token: {t:?}"),
    }
}

fn statement(b: Block<'_>, i: usize) -> pdxscript::Statement<'_> {
    b.get(i).and_then(Entry::statement).expect("a statement")
}

fn text_at(b: Block<'_>, i: usize) -> &str {
    b.get(i).and_then(Entry::token).and_then(|t| t.as_str()).expect("a token")
}

fn kinds(d: &Document) -> Vec<&str> {
    d.warnings().iter().map(|w| w.kind).collect()
}

// ---------------------------------------------------------------------------------------------
// test_pdxscript.lua

#[test]
fn operators() {
    let all = "a=1 b==2 c!=3 d<4 e>5 f<=6 g>=7";
    let d = doc("a = 1 b == 2 c != 3 d < 4 e > 5 f <= 6 g >= 7 h ?= 8");
    assert_eq!(show(d.root()), format!("{all} h?=8"));
    let ops: Vec<u8> = d.root().statements().map(|s| s.op as u8).collect();
    assert_eq!(ops, [1, 2, 3, 4, 5, 6, 7, 8], "the world store's codes");
    assert_eq!(shown(all), all);
    assert_eq!(shown("x={y=z}"), "x={y=z}");
}

#[test]
fn question_marks() {
    assert_eq!(shown("owner? = { is_ai = no }"), "owner?={is_ai=no}");
    assert_eq!(shown("owner?={ }"), "owner?={}");
    assert_eq!(shown("owner ?= { }"), "owner?={}");
    let d = doc("owner ?= { }");
    let s = statement(d.root(), 0);
    assert_eq!((s.key.text, s.op), (&b"owner"[..], Op::from_bytes(b"?=").unwrap()));
    let d = doc("owner?={ }");
    let s = statement(d.root(), 0);
    assert_eq!((s.key.text, s.op), (&b"owner?"[..], Op::Eq));
}

#[test]
fn lines() {
    let d = doc("a = b\n\nc = { d = e }\n");
    let root = d.root();
    assert_eq!(root.len(), 2);
    let a = statement(root, 0);
    assert_eq!((a.key.text, a.value.text(), a.key.quoted), (&b"a"[..], Some(&b"b"[..]), false));
    assert_eq!((a.line, statement(root, 1).line), (1, 3));
    let c = block_at(root, 1);
    assert_eq!((c.line(), c.last(), statement(c, 0).key.line), (3, Some(3), 3));
    assert_eq!((root.line(), root.last()), (1, None));
    assert_eq!(d.name(), "t.txt");
    assert!(d.warnings().is_empty());

    // last: the line of the '}' (or ']') that closes a block, or of the end of the file
    let d = doc("a = {\n  b = 1\n\n}\nc = { d = {\n} }\n[[P]\n x = 1\n]\ne = {\n");
    let root = d.root();
    assert_eq!(block_at(root, 0).last(), Some(4));
    assert_eq!(block_at(root, 1).last(), Some(6));
    assert_eq!(block_at(block_at(root, 1), 0).last(), Some(6));
    assert_eq!(block_at(root, 2).last(), Some(9));
    assert_eq!(block_at(root, 3).last(), Some(11));
}

#[test]
fn duplicates_and_words() {
    assert_eq!(shown("a = 1 a = 2 b = 3 a = 1"), "a=1 a=2 b=3 a=1");
    let words = [
        "event_target:foo", "value:my_value|PARAM|5|", "root.owner.capital_scope", "scope:x", "@my_var",
        "$PARAM$", "$PARAM|default$", "$PARAM$_flag", "-1.5", "+0.05", "2200.01.01",
        "trait/icon_element/tier_$TIER$", "Ni'amh", "X'u-an", "100%", "255.000,alpha_fade", "30§", "été",
        "a;b", "f(x)*2",
    ];
    let d = doc(&format!("list = {{ {} }}", words.join(" ")));
    let list = block_at(d.root(), 0);
    let got: Vec<&str> = list.tokens().filter_map(|t| t.as_str()).collect();
    assert_eq!(got, words);
    assert_eq!(
        shown("event_target:x.owner = { exists = owner } check_variable = { which = v value >= value:sv|A|1| }"),
        "event_target:x.owner={exists=owner} check_variable={which=v value>=value:sv|A|1|}"
    );
}

#[test]
fn strings() {
    let d = doc("a = \"x # not a comment\" # a comment\nb = \"say \\\"hi\\\" \\\\[Root.GetName]\"\nc = \"\"\n\"key\" = value");
    let root = d.root();
    assert_eq!(
        show(root),
        "a=\"x # not a comment\" b=\"say \\\"hi\\\" \\\\[Root.GetName]\" c=\"\" \"key\"=value"
    );
    let a = statement(root, 0).value.token().unwrap();
    assert_eq!((a.quoted, a.text), (true, &b"x # not a comment"[..]));
    let b = statement(root, 1).value.token().unwrap();
    assert_eq!(b.text, b"say \\\"hi\\\" \\\\[Root.GetName]", "escapes kept as written");
    assert_eq!(&*b.unescaped(), b"say \"hi\" \\[Root.GetName]");
    assert_eq!(&*unescape(b"plain"), b"plain");
    assert_eq!(statement(root, 2).value.text(), Some(&b""[..]));
    assert!(statement(root, 3).key.quoted);
    assert_eq!(statement(root, 3).line, 4);

    // a string over several lines (vanilla passes triggers to inline scripts so)
    let d = doc("inline_script = {\n\tTRIGGER = \"owner? = {\n\t\thas_x = no\n\t}\"\n\tAMOUNT = 1.5\n}\nnext = 1");
    let block = block_at(d.root(), 0);
    assert_eq!(statement(block, 0).value.text(), Some(&b"owner? = {\n\t\thas_x = no\n\t}"[..]));
    assert_eq!(statement(block, 1).line, 5);
    assert_eq!(statement(d.root(), 1).line, 7);
    // an escaped backslash does not escape the quote after it
    assert_eq!(shown("a = \"\\\\\" b = c"), "a=\"\\\\\" b=c");
}

#[test]
fn comments_and_math() {
    let d = doc("# header\na = b # trailing { not a block\n#c = d\ne = f#tight\n# last line without newline");
    assert_eq!(show(d.root()), "a=b e=f");
    assert_eq!(statement(d.root(), 1).line, 4);
    for empty in ["# only a comment", "", "\n\n  \t\n"] {
        assert!(doc(empty).root().is_empty(), "{empty:?}");
    }

    // inline math is one token with its brackets
    let d = doc("count = @[ count * 2 ]\nv = @\\[ ( $P$ + 1 ) / | 2 - $Q|3$ | ]\n\"CHANCE\" = @\\[($A$+1)]\nw = 1");
    let root = d.root();
    let value = |i| statement(root, i).value.token().unwrap();
    assert_eq!(value(0).text, b"@[ count * 2 ]");
    assert_eq!(value(1).text, b"@\\[ ( $P$ + 1 ) / | 2 - $Q|3$ | ]");
    assert!(statement(root, 2).key.quoted);
    assert_eq!(value(2).text, b"@\\[($A$+1)]");
    assert_eq!(statement(root, 3).line, 4);
    let d = doc("x = @[ a +\n b ] y = 1");
    let x = statement(d.root(), 0).value.token().unwrap();
    assert_eq!((x.text, x.quoted), (&b"@[ a +\n b ]"[..], false));
    assert_eq!(statement(d.root(), 1).line, 2);

    assert_eq!(
        shown("@tier1cost = 100\n@x = -1.5\nkey = { cost = @tier1cost }"),
        "@tier1cost=100 @x=-1.5 key={cost=@tier1cost}"
    );
}

#[test]
fn parameter_blocks() {
    let d = doc("effect = {\n\toptimize_memory\n\t[[ENERGY]\n\t\tadd_resource = { energy = $ENERGY$ }\n\t]\n\t[[!ENERGY] add_resource = { minerals = 100 } ]\n\t[[A]\n\t\t[[!B]\n\t\t\tx = y\n\t\t]\n\t]\n}");
    assert_eq!(
        show(d.root()),
        "effect={optimize_memory [[ENERGY]add_resource={energy=$ENERGY$}] [[!ENERGY]add_resource={minerals=100}] [[A][[!B]x=y]]}"
    );
    let block = block_at(d.root(), 0);
    let condition = |i| match block.get(i) {
        Some(Entry::Condition(c)) => c,
        e => panic!("not a condition: {e:?}", e = e.is_some()),
    };
    assert_eq!((condition(1).param, condition(1).negated), (&b"ENERGY"[..], false));
    assert_eq!(block.get(1).unwrap().line(), 3);
    assert_eq!(statement(condition(1).body, 0).key.text, b"add_resource");
    assert_eq!((condition(2).param, condition(2).negated), (&b"ENERGY"[..], true));
    assert!(matches!(condition(3).body.get(0), Some(Entry::Condition(c)) if c.param == b"B"));
    // `]` right after a word ends it
    assert_eq!(shown("[[P] a = $P$]"), "[[P]a=$P$]");
}

#[test]
fn typed_blocks() {
    let d = doc("color = hsv { 0.5 0.2 0.8 }\nmap = rgb{ 1 2 3 }\nc = hsv360 { 360 50 50 }\nh = hex { aabbcc }");
    assert_eq!(show(d.root()), "color=hsv{0.5 0.2 0.8} map=rgb{1 2 3} c=hsv360{360 50 50} h=hex{aabbcc}");
    let color = block_at(d.root(), 0);
    assert_eq!((color.tag(), color.len(), text_at(color, 1), color.line()), (Some(&b"hsv"[..]), 3, "0.2", 1));
    // in a list (common/colors)
    let d = doc("colors = {\n\trgb { 142 188 241 }\n\thsv { 0.1 0.2 0.3 }\n}");
    assert_eq!(show(d.root()), "colors={rgb{142 188 241} hsv{0.1 0.2 0.3}}");
    assert_eq!(block_at(block_at(d.root(), 0), 0).tag(), Some(&b"rgb"[..]));
    assert!(d.warnings().is_empty());
    // a quoted value before a block is a value, then a block
    assert_eq!(shown("a = \"hsv\" { 1 }"), "a=\"hsv\" {1}");
}

#[test]
fn nested_and_mixed() {
    let d = doc("a = { { 1 2 } { { 3 } { 4 } } {} }\nprerequisites = { tech_a OR = { tech_b tech_c } \"tech_d\" }");
    assert_eq!(show(d.root()), "a={{1 2} {{3} {4}} {}} prerequisites={tech_a OR={tech_b tech_c} \"tech_d\"}");
    assert!(d.warnings().is_empty());
    let list = block_at(d.root(), 0);
    assert_eq!(list.len(), 3);
    assert!(matches!(list.get(0), Some(Entry::Block(_))));
    assert_eq!(text_at(block_at(list, 0), 1), "2");
    assert_eq!(text_at(block_at(block_at(list, 1), 1), 0), "4");
    assert!(block_at(list, 2).is_empty());
    let mixed = block_at(d.root(), 1);
    assert_eq!(text_at(mixed, 0), "tech_a");
    assert_eq!(statement(mixed, 1).op, Op::Eq);
    assert!(mixed.get(2).and_then(Entry::token).unwrap().quoted);
    assert_eq!(shown("{ a = 1 }\n{ b = 2 }"), "{a=1} {b=2}");
}

#[test]
fn bom_and_line_ends() {
    let d = doc("\u{feff}a = b\nc = d");
    assert_eq!(show(d.root()), "a=b c=d");
    assert_eq!(statement(d.root(), 0).key.text, b"a");
    assert_eq!(error("\u{feff}a = !"), "t.txt:1:5: '!' that is not part of '!=' or '[[!'");
    let d = doc("a = b\r\nc = \"x\"\r\n\r\nd = { e }\r\n");
    assert_eq!(show(d.root()), "a=b c=\"x\" d={e}");
    assert_eq!(statement(d.root(), 0).value.text(), Some(&b"b"[..]));
    assert_eq!(statement(d.root(), 2).line, 4);
    assert_eq!(shown("a = 1\tb = 2\u{c}c = 3\u{b}d = 4"), "a=1 b=2 c=3 d=4");
}

#[test]
fn errors() {
    for (text, want) in [
        ("a = {\n\tb = = c\n}", "t.txt:2:6: expected a value after '='"),
        ("a = {\n\tb = \"open\n}\n", "t.txt:2:6: the string is not closed (no '\"')"),
        ("e = {\n\t[[P]\n\t\tx = [y\n\t]\n}", "t.txt:3:7: '[' inside a parameter block that does not start '[[NAME]' or '@['"),
        ("a = { b ! c }", "t.txt:1:9: '!' that is not part of '!=' or '[[!'"),
        ("a = @[ 1 + 2", "t.txt:1:5: inline math is not closed (no ']')"),
        ("a =\n", "t.txt:2:1: the file ends after '=' (no value)"),
        ("e = {\n\t[[P]\n\t\tx = y\n\t}\n}", "t.txt:4:2: '}' inside [[P] (line 2), which ']' closes"),
        ("[[!P]\n\tx = y\n", "t.txt:3:1: the file ends inside [[!P] (line 1)"),
        ("a = { b = }", "t.txt:1:11: expected a value after '='"),
    ] {
        assert_eq!(error(text), want, "{text:?}");
    }
}

#[test]
fn tolerances() {
    let d = doc("trait_bg_council = {\n\tcolor = { 1 2 3 }\n}\ntrait_bg_active_glow {\n\tcolor = { 4 5 6 }\n}");
    assert_eq!(show(d.root()), "trait_bg_council={color={1 2 3}} trait_bg_active_glow={color={4 5 6}}");
    assert_eq!(statement(d.root(), 1).op, Op::Eq);
    assert_eq!(kinds(&d), ["missing_operator"]);
    assert_eq!((d.warnings()[0].line, d.warnings()[0].col), (4, 1));

    let d = doc("objectTypes = {\n\tpdxmesh = {\n\t\tname = x\n\t}\n");
    assert_eq!(show(d.root()), "objectTypes={pdxmesh={name=x}}");
    assert_eq!(kinds(&d), ["missing_close"]);
    let d = doc("a = { b = { c = d");
    assert_eq!(show(d.root()), "a={b={c=d}}");
    assert_eq!(d.warnings().len(), 2, "one per block left open");

    let d = doc("a = { b = c }\n}\nd = e");
    assert_eq!(show(d.root()), "a={b=c} d=e");
    assert_eq!(kinds(&d), ["extra_close"]);
    assert_eq!(d.warnings()[0].line, 2);

    // outside parameter blocks [ and ] are bytes of words (2.8's `log = [fromfrom.GetName]`)
    let d = doc("a = [from.GetName]\nb = x]y\nc = [d] e = f");
    assert_eq!(show(d.root()), "a=[from.GetName] b=x]y c=[d] e=f");
    assert_eq!(kinds(&d), ["bracket_word"; 3]);
    assert_eq!(shown("e = {\n\t[[P]\n\t\tx = $P$]\n}"), "e={[[P]x=$P$]}");

    // an operator where a key should be (2.2 to 2.5's name lists) is skipped
    let d = doc("ion_cannon = { = { a b }\n}\nx = 1");
    assert_eq!(show(d.root()), "ion_cannon={{a b}} x=1");
    assert_eq!(kinds(&d).first(), Some(&"stray_operator"));
    assert_eq!(shown("x = 1\n= 2"), "x=1 2");
    let d = doc("a = { = } b = c }\nd = e");
    assert_eq!(show(d.root()), "a={b=c} d=e");
    assert_eq!(d.warnings().len(), 2);
}

#[test]
fn write_and_read_again() {
    let text = "@v = 3\na = { b = \"c d\" e = { 1 2 3 } f = hsv { 0.1 0.2 0.3 } }\ng >= @[ v * 2 ]\nlist = { x \"y\" { 1 } rgb { 1 2 3 } }\ns = {\n\toptimize_memory\n\t[[P]\n\t\tk = $P$\n\t]\n\t[[!P] k = 0 ]\n}\n\"quoted key\" != \"multi\nline\"\n{ anonymous = yes }\n";
    let d = doc(text);
    let written = String::from_utf8(d.write()).unwrap();
    assert_eq!(shown(&written), show(d.root()));
    assert_eq!(written.lines().next(), Some("@v = 3"));
    assert!(written.contains("f = hsv { 0.1 0.2 0.3 }"));
    assert!(written.contains("[[!P]\n\t\tk = 0\n\t]"));
    assert!(doc("").write().is_empty());
}

// ---------------------------------------------------------------------------------------------
// test_pdxlexer.lua (its expected calls are those the game's own lexers gave in the emulator)

/// the calls as `rc:type:text`, `W` for a word the static lexer decides
fn calls_of(version: &str, text: &[u8]) -> String {
    let out = lexer::tokenize(text, Profile::of(Some(version)), None, false);
    let parts: Vec<String> = out
        .calls
        .iter()
        .map(|c| {
            let kind = c.kind.map_or("W".to_string(), |k| k.to_string());
            format!("{}:{kind}:{}", c.rc, String::from_utf8_lossy(&c.text))
        })
        .collect();
    parts.join(" ")
}

/// the state after each call, as `line,pos,last,ungot`
fn states_of(version: &str, text: &[u8]) -> String {
    let out = lexer::tokenize(text, Profile::of(Some(version)), None, false);
    let parts: Vec<String> = out
        .calls
        .iter()
        .map(|c| format!("{},{},{},{}", c.line, c.pos, c.last, c.ungot as u8))
        .collect();
    parts.join(" ")
}

#[test]
fn lexer_profiles() {
    let of = |v| Profile::of(Some(v));
    assert!(of("1.0.2").long_overflow);
    assert!(!of("1.1.0").long_overflow);
    assert!(!of("1.2.5").comparisons);
    assert!(of("2.4.1").comparisons);
    assert!(!of("2.5.0").bang_token);
    assert!(of("3.12.5").bang_token);
    assert!(Profile::of(None).bang_token);
    assert!(!of("4.5.2").uncertain);
    assert!(!of("4.6.0").uncertain);
    assert!(of("1.5.0").uncertain);
    assert!(of("3.0.1").uncertain);
    assert!(!of("3.0.1").bang_token, "a gap takes the earlier profile");
    assert_eq!(compare_versions("3.12.5", "3.9.1"), Ordering::Greater);
    assert_eq!(compare_versions("2.2", "2.2.0"), Ordering::Equal);
}

#[test]
fn lexer_calls() {
    for (version, text, want) in [
        ("1.2.5", &b"a >= b"[..], "1:W:a 1:467:> 1:1:= 0:W:b"),
        ("2.3.0", b"a >= b", "1:W:a 1:971:>= 0:W:b"),
        ("4.5.2", b"a<=b", "1:W:a 1:972:<= 0:W:b"),
        ("4.5.2", b"a > = b", "1:W:a 1:467:> 1:1:= 0:W:b"),
        ("4.5.2", b"a == b", "1:W:a 1:1:= 1:1:= 0:W:b"),
        ("4.5.2", b"a ?= b", "1:W:a 1:W:? 1:1:= 0:W:b"),
        ("4.5.2", b"owner?={ }", "1:W:owner? 1:1:= 1:3:{ 1:4:} 0:4:}"),
        // !
        ("2.5.0", b"a != b\nc", "1:W:a 0:W:c"),
        ("2.5.0", b"a !", "1:W:a 0:9:!"),
        ("3.12.5", b"a != b", "1:W:a 1:1063:!= 0:W:b"),
        ("3.12.5", b"!a", "1:1062:! 0:W:a"),
        ("3.12.5", b"[[!P] b ]", "1:W:[[ 1:1062:! 1:W:P] 1:W:b 0:W:]"),
        // comments
        ("4.5.2", b"a # c\nb", "1:W:a 0:W:b"),
        ("4.5.2", b"a;b\nc", "1:W:a 0:W:c"),
        ("4.5.2", b"a = \"x # y\"", "1:W:a 1:1:= 1:15:x # y 0:15:x # y"),
        ("4.5.2", b"# only", "0:9:#"),
        // quoted strings
        ("4.5.2", b"\"a\\\"b\"", "1:15:a\"b 0:15:a\"b"),
        ("4.5.2", b"\"a\\\\b\"", "1:15:a\\b 0:15:a\\b"),
        ("4.5.2", b"\"a\nb\" c", "1:15:a\nb 0:W:c"),
        ("4.5.2", b"a = \"abc", "1:W:a 1:1:= 1:15:abc 0:15:abc"),
        ("4.5.2", b"a\"b\"c", "1:W:a 1:15:b 0:W:c"),
        // words, numbers, NUL
        ("4.5.2", b"1 -1 -a 1a .5 2200.01.01", "1:12:1 1:12:-1 1:12:-a 1:12:1a 1:12:.5 0:12:2200.01.01"),
        ("4.5.2", b"a,b(c)", "1:W:a 1:8:, 1:W:b 1:5:( 1:W:c 1:6:) 0:6:)"),
        ("4.5.2", b"@[x+1]", "0:W:@[x+1]"),
        ("4.5.2", b"a b", "1:W:a 0:W:b"),
        ("1.1.0", b"a\0b c", "1:W:a 0:W:c"),
        ("2.3.0", b"a\0b c", "1:W:a\0b 0:W:c"),
        ("1.1.0", b"a \0 b", "1:W:a 1:0: 0:W:b"),
        ("2.3.0", b"a \0 b", "1:W:a 1:12:\0 0:W:b"),
        ("4.5.2", b"a\x1cb", "0:W:a\x1cb"),
    ] {
        assert_eq!(calls_of(version, text), want, "{version} {:?}", String::from_utf8_lossy(text));
    }
    // a byte >= 0x80 is part of a word (not UTF-8, so compared as bytes)
    let out = lexer::tokenize(b"a\xffb", Profile::of(Some("4.5.2")), None, false);
    assert_eq!((out.calls.len(), out.calls[0].rc, &out.calls[0].text[..]), (1, 0, &b"a\xffb"[..]));

    let out = lexer::tokenize(b"\"a\\nb\"", Profile::of(Some("4.5.2")), None, false);
    assert_eq!((&out.calls[0].text[..], out.warnings.len()), (&b"a\\nb"[..], 1));
    let out = lexer::tokenize(b"\"\"", Profile::of(Some("4.5.2")), None, false);
    assert_eq!((&out.calls[0].text[..], out.calls[0].size), (&b""[..], 2));
}

#[test]
fn lexer_states() {
    // after > the next byte is read and put back (2.x); 1.x does not look
    assert_eq!(states_of("1.2.5", b"a > b"), "1,2,32,0 1,3,62,0 1,6,255,0");
    assert_eq!(states_of("2.3.0", b"a > b"), "1,2,32,0 1,4,32,1 1,6,255,0");
    // a line feed put back lowers the line until it is read again
    assert_eq!(states_of("4.5.2", b"a >\n= b"), "1,2,32,0 0,4,10,1 2,5,61,0 2,8,255,0");
    assert_eq!(states_of("4.5.2", b"a\r\nb"), "1,2,13,0 2,5,255,0");
}

#[test]
fn lexer_lookup_peek_and_read_until() {
    let lookup = |key: &[u8]| match key {
        b"yes" => Some(16376),
        b"not" => Some(1062),
        _ => None,
    };
    let out = lexer::tokenize(b"YES Not maybe", Profile::of(Some("4.5.2")), Some(&lookup), false);
    let kinds: Vec<Option<u32>> = out.calls.iter().map(|c| c.kind).collect();
    assert_eq!(kinds, [Some(16376), Some(1062), Some(lexer::id::STRING)]);

    let mut lex = Lexer::new(b"a @[ x + 1 ] b", Profile::of(Some("4.5.2")), None);
    assert_eq!(lex.next(), 1);
    assert_eq!(lex.peek(), None, "@[ is a word the static lexer decides");
    assert_eq!(lex.next(), 1, "the peeked call");
    assert_eq!(&*lex.text, b"@[");
    assert_eq!(lex.read_until(b']'), Some(&b"x + 1 "[..]));
    assert_eq!(lex.next(), 0);
    assert_eq!(&*lex.text, b"b");
}

// ---------------------------------------------------------------------------------------------
// test_pdxast.lua (its "an edited token is printed" has no counterpart: an Ast's tokens are ranges
// of the source, and edits go through a Builder)

fn tree_of<'a>(text: &'a str, version: Option<&'a str>) -> ast::Ast<'a> {
    ast::parse(text.as_bytes(), &ast::Options { version, ..Default::default() })
}

fn codes(a: &ast::Ast<'_>) -> String {
    let codes: Vec<&str> =
        a.diagnostics.iter().map(|d| d.code).filter(|&c| c != "uncertain_version").collect();
    codes.join(" ")
}

fn key_text<'a>(a: &ast::Ast<'a>, node: &ast::Node) -> &'a [u8] {
    match &node.kind {
        NodeKind::Statement { key, .. } => key_text(a, key),
        NodeKind::Value(v) => a.text(v.token),
        _ => panic!("no key"),
    }
}

fn value_of(node: &ast::Node) -> &ast::Value {
    match &node.kind {
        NodeKind::Statement { value: Some(v), .. } => value_of(v),
        NodeKind::Value(v) => v,
        _ => panic!("no value"),
    }
}

#[test]
fn ast_is_lossless() {
    for text in [
        "",
        "   \n\n",
        "# only a comment",
        "a = b",
        "\u{feff}a = b # with a BOM\r\n",
        "a=b\tc   =   { d\n\n\te }  # c\n; d = e\n",
        "x = \"a \\\" b\" y = @[ 1 + 2 ] z = { rgb { 1 2 3 } }",
        "e = {\n\t[[P]\n\t\tx = $P$\n\t]\n\t[[!Q] y = z ]\n}\n",
        "a = { b = c",
        "a = b } } c = d",
        "a = \"unclosed",
        "f(x), y; z",
    ] {
        assert_eq!(tree_of(text, None).print(), text.as_bytes(), "{text:?}");
    }
}

#[test]
fn ast_positions_and_walk() {
    let a = tree_of("a = {\n\tb = c\n}\n", None);
    let st = &a.entries[0];
    assert_eq!((st.from, st.to), (0, 14), "tokens, half open");
    let NodeKind::Statement { value: Some(value), .. } = &st.kind else { panic!("a statement") };
    let NodeKind::Block { entries, close, .. } = &value.kind else { panic!("a block") };
    let NodeKind::Statement { key, .. } = &entries[0].kind else { panic!("a statement") };
    let key = &a.tokens[value_of(key).token];
    assert_eq!((key.line, key.col), (2, 2));
    assert_eq!(a.tokens[close.unwrap()].line, 3);

    let a = tree_of("a = { b = c d }", None);
    let mut kinds = Vec::new();
    a.walk(&mut |node, _| {
        kinds.push(match node.kind {
            NodeKind::Statement { .. } => "statement",
            NodeKind::Value(_) => "value",
            NodeKind::Block { .. } => "block",
            NodeKind::Condition { .. } => "condition",
            NodeKind::Error { .. } => "error",
        })
    });
    assert_eq!(kinds.join(" "), "statement value block statement value value value");
}

#[test]
fn ast_values() {
    let a = tree_of(
        "a = \"s \\\" t\"\nb = 12\nc = -1.5\nd = 2200.01.01\ne = yes\nf = @var\ng = $PARAM|default$_x\nh = event_target:x.owner?\ni = @[ ( 1 + 2 ) * -x ]\nj = word\n",
        None,
    );
    let kind = |name: &str| {
        let node = a.entries.iter().find(|n| key_text(&a, n) == name.as_bytes()).unwrap();
        &value_of(node).kind
    };
    assert!(matches!(kind("a"), ValueType::String(s) if s == b"s \" t"));
    assert!(matches!(kind("b"), ValueType::Number { integer: true, .. }));
    assert!(matches!(kind("c"), ValueType::Number { value: Some(v), .. } if *v == -1.5));
    assert!(matches!(kind("d"), ValueType::Date));
    assert!(matches!(kind("e"), ValueType::Bool(true)));
    assert!(matches!(kind("f"), ValueType::Variable(n) if n == b"var"));
    assert!(matches!(kind("g"), ValueType::Parameter(p) if p[0] == b"PARAM"));
    let ValueType::Scope(links) = kind("h") else { panic!("a scope chain") };
    assert_eq!(links.len(), 2);
    assert_eq!((links[0].prefix.as_deref(), &links[0].name[..]), (Some(&b"event_target"[..]), &b"x"[..]));
    assert!(links[1].nullable);
    let ValueType::Math { expression: Ok(Math::Binary { op: b'*', left, right }), .. } = kind("i") else {
        panic!("math with * at the top")
    };
    assert!(matches!(**left, Math::Binary { op: b'+', .. }));
    let Math::Neg(operand) = &**right else { panic!("unary minus") };
    assert!(matches!(&**operand, Math::Name { name, .. } if name == b"x"));
    assert!(matches!(kind("j"), ValueType::Word));
}

#[test]
fn ast_math() {
    let Ok(Math::Binary { op: b'-', left, .. }) = ast::parse_math(b"1 + 2 * 3 - 4 / 2") else {
        panic!("- last")
    };
    let Math::Binary { op: b'+', right, .. } = *left else { panic!("left associative") };
    assert!(matches!(*right, Math::Binary { op: b'*', .. }));
    assert!(ast::parse_math(b"1 +").is_err());
    let Ok(Math::Binary { left, .. }) = ast::parse_math(b"| 1 - $X$ | / 2") else { panic!("a division") };
    let Math::Abs(operand) = *left else { panic!("absolute value") };
    let Math::Binary { right, .. } = *operand else { panic!("a subtraction") };
    assert!(matches!(*right, Math::Name { ref name, .. } if name == b"X"));
}

#[test]
fn ast_reads_as_the_game() {
    let a = tree_of("a ?= b", None);
    assert_eq!(a.entries.len(), 2, "?= is the word ? and =");
    assert_eq!(key_text(&a, &a.entries[1]), b"?");
    assert_eq!(codes(&a), "question_operator");
    let a = tree_of("owner?= { }", None);
    assert_eq!(key_text(&a, &a.entries[0]), b"owner?");
    assert_eq!(codes(&a), "");
    assert_eq!(tree_of("a = b ; c = d\ne = f", None).entries.len(), 2);
    let a = tree_of("a = f(x)", None);
    assert_eq!(a.text(value_of(&a.entries[0]).token), b"f");
}

#[test]
fn ast_versions() {
    let a = tree_of("a != b\nc = d", Some("2.5.0"));
    assert_eq!(a.entries.len(), 2, "! starts a comment");
    assert!(matches!(a.entries[0].kind, NodeKind::Value(_)));
    assert_eq!(codes(&a), "bang_comment");
    let a = tree_of("a != b", Some("4.5.2"));
    let NodeKind::Statement { op: Some(op), .. } = a.entries[0].kind else { panic!("a statement") };
    assert_eq!(a.text(op), b"!=");
    assert_eq!(codes(&tree_of("a >= 1", Some("1.2.5"))), "two_token_comparison");
    assert_eq!(codes(&tree_of("a = @[ 1 + 2 ]\nz = z", Some("1.2.5"))), "no_inline_math");
    assert!(codes(&tree_of("@a = @[ 1 + 2 ] @b = 5 c = @b", Some("4.5.2"))).contains("variable_value_eats"));
    assert!(codes(&tree_of("a = b\n@x = 5\n", Some("4.5.2"))).contains("stale_key"));
    assert_eq!(codes(&tree_of("@x = 5\n@y = 6\n", Some("4.5.2"))), "");
}

#[test]
fn ast_tolerances() {
    let a = tree_of("key { a = b }", None);
    assert_eq!(codes(&a), "missing_operator");
    assert!(matches!(a.entries[0].kind, NodeKind::Statement { missing_operator: true, .. }));
    assert_eq!(codes(&tree_of("a = { b = c", None)), "missing_close");
    let a = tree_of("a = b } c = d", None);
    assert_eq!(codes(&a), "extra_close");
    assert_eq!(a.entries.len(), 3, "an error node between the statements");
    assert_eq!(codes(&tree_of("ion_cannon = { = { a } }", None)), "stray_operator");
    assert_eq!(codes(&tree_of("a = = b", None)), "no_value stray_operator");
}

#[test]
fn ast_tree_is_the_parsed_tree() {
    let text = "@v = 3\na = { b = \"c d\" e = { 1 2 3 } f = hsv { 0.1 0.2 0.3 } }\ng >= @[ v * 2 ]\nlist = { x \"y\" { 1 } rgb { 1 2 3 } }\ns = {\n\toptimize_memory\n\t[[P]\n\t\tk = $P$\n\t]\n}\n";
    let (want, got) = (doc(text), tree_of(text, None).tree());
    assert_eq!(show(got.root()), show(want.root()));
    assert_eq!(got.write(), want.write());
    assert_eq!(statement(got.root(), 4).line, statement(want.root(), 4).line);
    assert_eq!(block_at(got.root(), 4).last(), block_at(want.root(), 4).last());
}

// ---------------------------------------------------------------------------------------------
// the Rust API

#[test]
fn fields() {
    let d = doc("a = 1 b = { c = d } a = 2 bare");
    let root = d.root();
    assert_eq!(root.field("a").and_then(Value::text), Some(&b"1"[..]));
    assert_eq!(root.last_field("a").and_then(Value::text), Some(&b"2"[..]));
    assert_eq!(root.fields(b"a").count(), 2);
    assert_eq!(root.field_text("a"), Some(&b"1"[..]));
    assert_eq!(root.field_text("b"), None);
    assert_eq!(root.field_block("b").and_then(|b| b.field_text("c")), Some(&b"d"[..]));
    assert!(root.field("missing").is_none());
    assert_eq!((root.statements().count(), root.tokens().count()), (3, 1));
}

#[test]
fn builder() {
    let mut b = Builder::new();
    b.assign("name", quoted("x y"))
        .statement("n", Op::from_bytes(b">=").unwrap(), "1")
        .open_statement("color", Op::Eq, Some(b"rgb"))
        .value("1")
        .close()
        .open_statement("s", Op::Eq, None)
        .open_condition("P", true)
        .assign("k", "$P$")
        .close()
        .open_block(None)
        .close()
        .close();
    let built = b.finish();
    assert_eq!(show(built.root()), "name=\"x y\" n>=1 color=rgb{1} s={[[!P]k=$P$] {}}");
    assert_eq!(show(parse(built.write(), "built").unwrap().root()), show(built.root()));

    // copies keep text and lines
    let source = doc("a = {\n\tb = c\n\t[[P] d ]\n}\ne = f\n");
    let mut b = Builder::new();
    b.copy_entries(source.root()).copy(source.root().get(1).unwrap());
    let copy = b.finish();
    assert_eq!(show(copy.root()), "a={b=c [[P]d]} e=f e=f");
    let a = block_at(copy.root(), 0);
    assert_eq!((a.line(), a.last(), statement(a, 0).line), (1, Some(4), 2));
    assert_eq!(statement(copy.root(), 2).line, 5);
}

/// a test thread has 2 MB of stack: recursion per level would not get far
#[test]
fn deep_input() {
    let text = format!("{}b = c{}", "a = { ".repeat(20_000), " }".repeat(20_000));
    let d = doc(&text);
    let written = d.write();
    assert_eq!(parse(written.clone(), "again").unwrap().write(), written);
    let mut b = Builder::new();
    b.copy_entries(d.root());
    assert_eq!(b.finish().write(), written);

    let a = tree_of(&text, None);
    assert_eq!(a.print(), text.as_bytes());
    a.walk(&mut |_, _| {});
    a.tree();
    pdxscript::versions::requirements(&a);
    let reading = pdxscript::reader::read(text.as_bytes(), Default::default(), Default::default());
    drop(reading);
    drop(a);
}
