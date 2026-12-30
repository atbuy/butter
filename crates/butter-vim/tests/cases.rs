//! Text and cursor, keys, and the text and cursor Vim leaves. `|` marks the
//! cursor, before the character it is on.
//!
//! Every case runs through Butter's interpreter. When Neovim is installed,
//! every case also runs in a headless Neovim, so the expectations are
//! Vim's own and not a guess at it.

use std::path::PathBuf;
use std::process::Command;

use butter_vim::{Buffer, Host, Key, Mode, NoHost, Request, Vim, key};

/// (start, keys, expected)
const CASES: &[(&str, &str, &str)] = &[
    // Word motions.
    ("|foo bar baz", "w", "foo |bar baz"),
    ("|foo.bar baz", "w", "foo|.bar baz"),
    ("|foo.bar baz", "W", "foo.bar |baz"),
    ("foo bar |baz", "b", "foo |bar baz"),
    ("|foo bar", "e", "fo|o bar"),
    ("foo |bar", "ge", "fo|o bar"),
    ("|foo bar\nbaz", "3w", "foo bar\nba|z"),
    ("|foo\n\nbar", "w", "foo\n|\nbar"),
    ("|foo bar", "4w", "foo ba|r"),
    // Line motions.
    ("  |foo bar", "0", "|  foo bar"),
    ("|  foo bar", "^", "  |foo bar"),
    ("|foo bar", "$", "foo ba|r"),
    ("|foo  \nx", "g_", "fo|o  \nx"),
    ("|a(b)c", "%", "a(b|)c"),
    ("|one\ntwo\nthree", "G", "one\ntwo\n|three"),
    ("one\ntwo\nth|ree", "gg", "on|e\ntwo\nthree"),
    ("|one\ntwo\nthree", "2G", "one\n|two\nthree"),
    ("abc|def\nab\nabcdef", "jj", "abcdef\nab\nabc|def"),
    ("ab|c\nabcdef", "$j", "abc\nabcde|f"),
    ("|abc\ndef", "j", "abc\n|def"),
    ("ab|c", "h", "a|bc"),
    ("|abc", "5l", "ab|c"),
    ("|x\n  a", "+", "x\n  |a"),
    ("x\n  |a", "-", "|x\n  a"),
    ("|abcdef", "4|", "abc|def"),
    // Finding characters.
    ("|a,b,c,d", "f,;", "a,b|,c,d"),
    ("|a,b,c,d", "2f,", "a,b|,c,d"),
    ("|a,b,c,d", "t,;", "a,|b,c,d"),
    ("a,b,|c,d", "F,", "a,b|,c,d"),
    ("a,b,|c,d", "T,", "a,b,|c,d"),
    ("|a,b,c,d", "f,;,", "a|,b,c,d"),
    // Paragraphs.
    ("|x\n\na\nb\n\nc", "}", "x\n|\na\nb\n\nc"),
    ("|x\n\na\nb\n\nc", "2}", "x\n\na\nb\n|\nc"),
    ("x\n\na\nb\n\n|c", "{", "x\n\na\nb\n|\nc"),
    ("|x\n\nab", "3}", "|x\n\nab"),
    // Searching.
    ("|foo bar baz", "/baz<CR>", "foo bar |baz"),
    ("|a x a x a", "/x<CR>n", "a x a |x a"),
    ("|a x a x a", "/x<CR>N", "a x a |x a"),
    ("|foo bar foo", "*", "foo bar |foo"),
    ("foo bar |foo", "#", "|foo bar foo"),
    ("|ab\nab", "d/b<CR>", "|b\nab"),
    ("|one two", "/\\vt(w)o<CR>", "one |two"),
    ("|x foo1 foo2", "/foo\\d<CR>n", "x foo1 |foo2"),
    // Delete.
    ("|foo bar baz", "dw", "|bar baz"),
    ("foo |bar baz", "dw", "foo |baz"),
    ("foo |bar\nbaz", "dw", "foo| \nbaz"),
    ("|foo bar baz", "d2w", "|baz"),
    ("|foo bar baz", "2dw", "|baz"),
    ("|foo bar", "de", "| bar"),
    ("foo |bar", "db", "|bar"),
    ("|one\ntwo\nthree", "dd", "|two\nthree"),
    ("one\ntwo\n|three", "dd", "one\n|two"),
    ("|one\ntwo\nthree", "2dd", "|three"),
    ("|one\ntwo\nthree", "dj", "|three"),
    ("one\n|two\nthree", "dk", "|three"),
    ("one\n  tw|o\nthree", "dd", "one\nthre|e"),
    ("|abc", "x", "|bc"),
    ("ab|c", "x", "a|b"),
    ("|abc", "2x", "|c"),
    ("ab|c", "X", "a|c"),
    ("|abc", "xp", "b|ac"),
    ("|foo bar", "D", "|"),
    ("foo |bar", "D", "foo| "),
    ("|a\n\nb", "d}", "|\nb"),
    ("|abc def", "d$", "|"),
    ("a|bc\ndef\nghi", "2D", "|a\nghi"),
    // Text objects.
    ("foo b|ar", "diw", "foo| "),
    ("foo b|ar baz", "daw", "foo |baz"),
    ("foo |bar", "daw", "fo|o"),
    ("foo  |  bar", "diw", "foo|bar"),
    ("a b |c d e", "d2aw", "a b |e"),
    ("a(b |c)d", "di(", "a(|)d"),
    ("a(b |c)d", "da(", "a|d"),
    ("a(b |c)d", "dib", "a(|)d"),
    ("f(a, (|b), c)", "d2i(", "f(|)"),
    ("if {\n  a|\n}", "di{", "if {\n|}"),
    ("x[1, |2]", "di[", "x[|]"),
    ("say \"he|llo\" now", "di\"", "say \"|\" now"),
    ("say \"he|llo\" now", "da\"", "say |now"),
    ("|say \"hello\" now", "di\"", "say \"|\" now"),
    ("a 'x|y' b", "di'", "a '|' b"),
    ("<a><b>|x</b></a>", "dit", "<a><b>|</b></a>"),
    ("<a><b>|x</b></a>", "dat", "<a>|</a>"),
    ("a\n|b\nc\n\nd", "dip", "|\nd"),
    ("|a\nb\n\nc", "dap", "|c"),
    // Change.
    ("|foo bar", "cwx<Esc>", "|x bar"),
    ("foo |bar baz", "cwnew<Esc>", "foo ne|w baz"),
    ("a(b |c)d", "ci(x<Esc>", "a(|x)d"),
    ("say \"he|llo\" now", "ci\"x<Esc>", "say \"|x\" now"),
    ("foo |bar", "Cx<Esc>", "foo |x"),
    ("  |foo", "ccx<Esc>", "  |x"),
    ("|foo", "Sx<Esc>", "|x"),
    ("|abc", "sx<Esc>", "|xbc"),
    ("|foo bar", "c2wx<Esc>", "|x"),
    // Yank and put.
    ("|one\ntwo", "yyp", "one\n|one\ntwo"),
    ("|one\ntwo", "yyP", "|one\none\ntwo"),
    ("|foo bar", "yw$p", "foo barfoo| "),
    ("|foo bar", "yiwwP", "foo fo|obar"),
    ("|foo bar", "yiw2P", "foofo|ofoo bar"),
    ("|one\ntwo", "yj2jp", "one\ntwo\n|one\ntwo"),
    ("|ab", "ylgp", "aa|b"),
    ("|one\ntwo", "yy3p", "one\n|one\none\none\ntwo"),
    ("|foo bar", "Y$p", "foo barfoo ba|r"),
    // Join.
    ("|one\ntwo", "J", "one| two"),
    ("|one\n   two", "J", "one| two"),
    ("|one\ntwo\nthree", "3J", "one two| three"),
    ("|one\ntwo", "gJ", "one|two"),
    ("|one \ntwo", "J", "one |two"),
    ("|f(\n)", "J", "f(|)"),
    // Case, replace, indent, numbers.
    ("|a b", "~", "A| b"),
    ("|abc", "3~", "AB|C"),
    ("|foo bar", "gUiw", "|FOO bar"),
    ("|Foo Bar", "guu", "|foo bar"),
    ("|Foo", "g~~", "|fOO"),
    ("|abc", "rx", "|xbc"),
    ("|abc", "3rx", "xx|x"),
    ("|a", ">>", "|  a"),
    ("    |a", "<<", "  |a"),
    ("|a\nb\nc", ">2j", "|  a\n  b\n  c"),
    ("|a\nb\nc", "2>>", "|  a\n  b\nc"),
    ("|x 7 y", "<C-a>", "x |8 y"),
    ("x |9", "5<C-a>", "x 1|4"),
    ("|x -1", "<C-a>", "x |0"),
    ("|x 3", "<C-x><C-x><C-x><C-x>", "x -|1"),
    ("|0x0f", "<C-a>", "0x1|0"),
    // Insert mode.
    ("|bc", "ia<Esc>", "|abc"),
    ("|ac", "ab<Esc>", "a|bc"),
    ("  |foo", "Ix<Esc>", "  |xfoo"),
    ("|foo", "Ax<Esc>", "foo|x"),
    ("  |foo", "obar<Esc>", "  foo\n  ba|r"),
    ("  |foo", "Obar<Esc>", "  ba|r\n  foo"),
    ("  |foo", "o<Esc>", "  foo\n|"),
    ("|x", "3ia<Esc>", "aa|ax"),
    ("|x", "2ofoo<Esc>", "x\nfoo\nfo|o"),
    ("|abc", "Rxy<Esc>", "x|yc"),
    ("|abc", "Rxy<BS><Esc>", "|xbc"),
    ("|", "ifoo bar<C-w><Esc>", "foo| "),
    ("|", "ifoo<C-u><Esc>", "|"),
    ("|x", "ia<C-o>$b<Esc>", "ax|b"),
    ("|", "ifoo<Esc>a<C-r>.<Esc>", "foofo|o"),
    ("a|b", "i<CR><Esc>", "a\n|b"),
    ("  |a", "A<CR>b<Esc>", "  a\n  |b"),
    ("|ab", "a<BS>x<Esc>", "|xb"),
    ("|a", "ix<C-t><Esc>", "  |xa"),
    // Undo and redo.
    ("|foo bar", "dwu", "|foo bar"),
    ("|foo bar", "dwu<C-r>", "|bar"),
    ("|foo bar", "cwx<Esc>u", "|foo bar"),
    ("a(b |c)d", "ci(x<Esc>u", "a(b |c)d"),
    ("|one\ntwo", "ddu", "|one\ntwo"),
    ("one\n|two", "ddu", "one\n|two"),
    ("|a b c", "xxxuu", "| b c"),
    ("|x", "ia<Esc>ib<Esc>u", "|ax"),
    ("|x", "ia<Esc>ib<Esc>uu", "|x"),
    ("|a", "3ix<Esc>u", "|a"),
    // Repeat.
    ("|a b c d", "dw..", "|d"),
    ("|a\nb\nc", "A;<Esc>j.j.", "a;\nb;\nc|;"),
    ("|foo foo foo", "cwbar<Esc>w.", "bar ba|r foo"),
    ("|a b c d e", "dw2.", "|d e"),
    ("|abcdef", "x3.", "|ef"),
    ("|a\nb\nc\nd", "Vjd.", "|"),
    ("|one two", "ciwX<Esc>w.", "X |X"),
    ("|a\nb", ">>j.", "  a\n|  b"),
    ("|ab", "x.u", "|b"),
    // Visual mode.
    ("|foo bar", "vld", "|o bar"),
    ("|foo bar", "veyP", "fo|ofoo bar"),
    ("|a\nb\nc", "Vjd", "|c"),
    ("|a\nb\nc", "Vj>", "|  a\n  b\nc"),
    ("|foo bar", "viwU", "|FOO bar"),
    ("|ab\ncd", "v$d", "|cd"),
    ("|abc", "vlrx", "|xxc"),
    ("|ab cd", "vecX<Esc>", "|X cd"),
    ("|one\ntwo\nthree", "VjJ", "one| two\nthree"),
    ("|foo bar", "yiwwviwp", "foo fo|o"),
    ("a(|bc)d", "vi(d", "a(|)d"),
    ("|a\nb", "vjd", "|"),
    ("ab|cd", "vhhd", "|d"),
    ("|abc", "vlohd", "|c"),
    ("|abc def", "vee~", "|ABC DEF"),
    ("|abc", "vl<Esc>x", "a|c"),
    ("|a\nb\nc", "Vjy", "|a\nb\nc"),
    ("|ab\ncd", "Vyjp", "ab\ncd\n|ab"),
    ("|a b c", "vly$gvd", "|b c"),
    // Registers.
    ("|foo bar", "\"ayiww\"aP", "foo fo|obar"),
    ("|a\nb\nc", "dddd\"2p", "c\n|a"),
    ("|foo bar", "yiwwdiw\"0P", "foofo|o "),
    ("|a b", "\"ayiww\"Ayiw\"ap", "a ba|b"),
    ("|ab", "\"_xp", "|b"),
    ("|ab", "x\"-p", "b|a"),
    // Macros.
    ("|a\nb\nc", "qqA!<Esc>jq2@q", "a!\nb!\nc|!"),
    ("|1\n1\n1", "qq<C-a>jq@q@@", "2\n2\n|2"),
    ("|a\nb\nc\nd", "qqddq10@q", "|"),
    ("|a\nb", "qqIx<Esc>jq@q", "xa\n|xb"),
    ("|a1\na2\na3", "qqf2r9q:2<CR>@q", "91\na|9\na3"),
    ("|x\nx\nx\nx", "qqrjjq100@q", "j\nj\nj\n|j"),
    // Ex commands and :s.
    ("|foo foo\nfoo", ":s/foo/bar/<CR>", "|bar foo\nfoo"),
    ("|foo foo\nfoo", ":%s/foo/bar/g<CR>", "bar bar\n|bar"),
    ("|a1 b2", ":s/\\(\\a\\)\\(\\d\\)/\\2\\1/g<CR>", "|1a 2b"),
    ("|foo", ":s/o/0/g<CR>u", "|foo"),
    (
        "|one\ntwo\nthree",
        ":2,3s/^/- /<CR>",
        "one\n- two\n|- three",
    ),
    ("|a\na", ":s/a/b/<CR>j:&&<CR>", "b\n|b"),
    ("|x\ny\nz", "Vj:s/$/;/<CR>", "x;\n|y;\nz"),
    ("|a\nb\nc", ":3<CR>", "a\nb\n|c"),
    ("|ab ab", ":s/b/\\U&x/g<CR>", "|aBX aBX"),
    (
        "|key=val",
        ":s/\\(\\w\\+\\)=\\(\\w\\+\\)/\\2=\\1/<CR>",
        "|val=key",
    ),
    ("|a.b.c", ":s/\\./-/g<CR>", "|a-b-c"),
    ("|path/to", ":s#/#::#<CR>", "|path::to"),
    ("|aaa", ":s/a/b/<CR>:s<CR>", "|bba"),
    ("|a\nb\nc", ":2d<CR>", "a\n|c"),
    ("|ab", "<C-v>", "|ab"),
    // Undo across lines, counts with inserts, visual edges.
    ("|a\nb", "ox<Esc>u", "|a\nb"),
    ("a\n|b", "Ox<Esc>u", "a\n|b"),
    ("|a\nb\nc", "jddkPu", "|a\nc"),
    ("|a\nb", "yyjpu", "a\n|b"),
    ("|a b", "Jxu", "|a b"),
    ("|a\nb", "Ju", "|a\nb"),
    ("|ab\ncd", "lJu", "a|b\ncd"),
    ("|a\nb\nc", ":%s/^/-/<CR>u", "|a\nb\nc"),
    ("|x", "3ax<Esc>", "xxx|x"),
    ("|ab", "A;<Esc>u", "|ab"),
    ("|abc", "wiX<Esc>u", "ab|c"),
    ("|a", "2Ab<Esc>", "ab|b"),
    ("|a", "3Ox<Esc>", "x\nx\n|x\na"),
    ("|a b c", "3cwX<Esc>", "|X"),
    ("|abc", "2sX<Esc>", "|Xc"),
    ("|a", "ix<Esc>3.", "xx|xxa"),
    ("|a\nb\nc", "A!<Esc>2j.", "a!\nb\nc|!"),
    ("|a b c d", "cwX<Esc>w2.", "X |X d"),
    ("|abc", "Rx<Esc>l.", "x|xc"),
    ("|abc", "2Rx<Esc>", "x|xc"),
    ("|ab", "Rxyz<Esc>", "xy|z"),
    ("|abc def", "ve<Esc>", "ab|c def"),
    ("|abc def", "vee<Esc>", "abc de|f"),
    ("|ab\ncd", "vjy", "|ab\ncd"),
    ("|ab\ncd", "vjyP", "|ab\ncab\ncd"),
    ("|ab\ncd", "Vyp", "ab\n|ab\ncd"),
    ("|ab\ncd", "Vy\"ap\"ap", "|ab\ncd"),
    ("|ab cd", "wviwy0viwp", "c|d cd"),
    ("|ab\ncd\nef", "jVyggVp", "|cd\ncd\nef"),
    ("|ab\ncd", "ylVp", "|a\ncd"),
    ("|abcdef", "lvlld", "a|ef"),
    ("|ab\ncd", "Vjd", "|"),
    ("ab\n|cd", "Vkd", "|"),
    ("|ab", "vjd", "|b"),
    ("|a1 a2", "v$<C-a>", "|a2 a2"),
    ("|abc", "vl~", "|ABc"),
    ("|ab\ncd", "vjJ", "ab| cd"),
    ("|ab\ncd\nef", "Vj>.", "|    ab\n    cd\nef"),
    ("|ab\ncd\nef", "Vjdp", "ef\n|ab\ncd"),
    ("|a b c", "vwy$p", "a b ca |b"),
    ("x |a b", "vi(d", "x | b"),
    ("|a\n\n\nb", "vipd", "|\n\nb"),
    ("|a\nb\n\nc", "vapd", "|c"),
    ("|foo bar", "veo<Esc>", "|foo bar"),
    ("|x \"a b\" y", "vi\"d", "x \"|\" y"),
    ("|x \"a b\" y", "va\"d", "x |y"),
    ("|x", "ifoo<Esc>uu<C-r><C-r>", "|foox"),
    ("|a", "xu<C-r>u", "|a"),
    ("|ab", "x:s/b/c/<CR>uu", "|ab"),
    ("|one", "cwtwo<Esc>uu", "|one"),
    ("|one two", "dwi<C-r>\"<Esc>", "one| two"),
    ("|ab", "yli<C-r>0<Esc>", "|aab"),
    ("|", "ifoo<Esc>o<C-a><Esc>", "foo\nfo|o"),
    ("|a", "ix<C-d><Esc>", "|xa"),
    ("    |a", "i<C-d><Esc>", " | a"),
    ("|ab\nxyz", "jA<C-y><C-y><Esc>", "ab\nxy|z"),
    ("|ab\nxyz", "A<C-e><Esc>", "ab|z\nxyz"),
    ("|a", "ib<Left>c<Esc>", "|cba"),
    ("|a", "ib<Right>c<Esc>", "ba|c"),
    ("|ab\ncd", "a<Down>x<Esc>", "ab\nc|xd"),
    ("|one two", "wi<C-o>0x<Esc>", "|xone two"),
    ("|one two", "A<C-o>b<Esc>", "one| two"),
    ("|a b", "qqdwq:<C-r>q<Esc>", "|b"),
    ("|ab", "ylq", "|ab"),
    ("|ab", "\"Ayl\"ap", "a|ab"),
    ("|a\nb", "\"ayy\"Ayyj\"ap", "a\nb\n|a\na"),
    ("|ab", "qayl\"Ap\"apq", "|ab"),
    ("|a\nb\nc\nd\ne", "qqddjq3@q", "b\n|d"),
    // Harder cases.
    ("|foo(bar)", "cw<Esc>", "|(bar)"),
    ("foo  |  bar", "cwx<Esc>", "foo  |xbar"),
    ("|a  b", "dw", "|b"),
    ("|  foo\nbar", "dw", "|foo\nbar"),
    ("foo |bar\n  baz", "d2w", "foo| "),
    ("|one two\nthree", "yw$p", "one twoone| \nthree"),
    ("|foo\nbar", "d/bar<CR>", "|bar"),
    ("x\n|  foo\nbar\nbaz", "dj", "x\n|baz"),
    ("|abc\ndef", "lvjd", "a|f"),
    ("|abc", "vy", "|abc"),
    ("|a\nb\nc", "Vjc<Esc>", "|\nc"),
    ("|  a\n  b", "Vjcx<Esc>", "  |x"),
    ("|a b", "cc<Esc>", "|"),
    ("|abc", "$i<CR><Esc>", "ab\n|c"),
    ("|foo bar", "wi<BS><BS>x<Esc>", "fo|xbar"),
    ("|x", "ix<Esc>.", "|xxx"),
    ("|ab", "a<Esc>", "|ab"),
    ("a|b", "A<C-w><Esc>", "|"),
    ("|foo", "ofoo<Esc>kdd.", "|"),
    ("|a\nb\nc\nd\ne", "2dd.", "|e"),
    ("|a\nb\nc", "yyjVp", "a\n|a\nc"),
    ("|ab cd", "yiwwviwp\"0p", "ab aba|b"),
    ("|ab cd", "yiwwviwpu", "ab |cd"),
    ("|(a (b) c)", "%", "(a (b) c|)"),
    ("|x (a)", "%", "x (a|)"),
    ("|a\nb\nc\nd", "50%", "a\n|b\nc\nd"),
    ("|ab ab ab", "*", "ab |ab ab"),
    ("|ab abc ab", "**", "|ab abc ab"),
    ("|ab abc ab", "g*", "ab |abc ab"),
    ("|a.b a.b", "/a.b<CR>", "a.b |a.b"),
    ("|xay x", "/x<CR>", "xay |x"),
    ("|a\nb\na", "?a<CR>", "a\nb\n|a"),
    ("|one", "/zz<CR>x", "|ne"),
    ("|ab", "d/zz<CR>", "|ab"),
    ("|a(b)c", "f(ci(x<Esc>", "a(|x)c"),
    ("|f(a) g(b)", "ci(x<Esc>", "f(|x) g(b)"),
    ("|  \"a\" b", "di\"", "  \"|\" b"),
    ("x \"a\" \"|b\"", "di\"", "x \"a\" \"|\""),
    ("|a 'b' c", "da'", "a |c"),
    ("{\n  |a\n}", "da{", "|"),
    ("{\n  |a\n}", "ci{x<Esc>", "{\n  |x\n}"),
    ("|<a href=\"x\">y</a>", "dit", "<a href=\"x\">|</a>"),
    ("|abc", "~~~", "AB|C"),
    ("|abcd", "2~.", "ABC|D"),
    ("|a\n\nb", "Vjd", "|b"),
    ("|abc", "vu", "|abc"),
    ("|ab", "vlU", "|AB"),
    ("|x12y", "<C-a>", "x1|3y"),
    ("|x 9", "<C-a>", "x 1|0"),
    ("|x 10", "<C-x>", "x |9"),
    ("|abc", "lr<CR>", "a\n|c"),
    ("|ab\ncd", "Jx", "ab|cd"),
    ("|a\n\nb", "J", "|a\nb"),
    ("|a\n\n\nb", "4J", "a| b"),
    ("|  a\nb", "gJ", "  a|b"),
    ("|a\nb\nc", "jVkJ", "a| b\nc"),
    ("|a\nb\nc\nd", "qqjddq@q", "a\n|c"),
    ("|a", "qqA1<Esc>q@qu", "a|1"),
    ("|abc", "qqxq@q@@u", "|c"),
    ("|ab", "\"ayl\"byl\"ap\"bp", "aa|ab"),
    ("|a b", "dw\"1p", "|b"),
    ("|a\nb\nc", "dd\"1p", "b\n|a\nc"),
    ("|a\nb\nc", "dd\"1pu.", "|b\nc"),
    ("|one two three", "dwdw\"1p\"2p", "|three"),
    ("|a\nb\nc\nd", "dddd\"1p..", "c\nb\n|a\nd"),
    ("|x", ":s/x/a\\rb/<CR>", "a\n|b"),
    ("|a,b", ":s/,/\\r/<CR>", "a\n|b"),
    ("|a b", ":s/\\v(\\w) (\\w)/\\2 \\1/<CR>", "|b a"),
    ("|Ab ab", ":s/ab/x/gi<CR>", "|x x"),
    ("|ab ab", ":s/b/&&/g<CR>", "|abb abb"),
    ("|a\nb\nc", ":%s/$/!/<CR>", "a!\nb!\n|c!"),
    ("|a1\nb\nc1", ":%s/1/2/<CR>", "a2\nb\n|c2"),
    ("|foo bar", ":s/\\<bar\\>/X/<CR>", "|foo X"),
    ("|x\ny\nz", ":.,+1s/^/#/<CR>", "#x\n|#y\nz"),
    ("|a\nb\nc", ":$<CR>", "a\nb\n|c"),
    ("|a\nb\nc", ":2;+1d<CR>", "|a"),
    ("|ab", "v<Esc>gvd", "|b"),
    ("|a\nb\nc", "Vjojd", "a\n|c"),
    ("|abc def", "wvbd", "|ef"),
    ("|a b", "vawd", "|b"),
    // Undo goes back to where the cursor was before the command, as Neovim
    // does since 0.13, and before the selection for one in visual mode.
    ("foo ba|r", "diwu", "foo ba|r"),
    ("foo ba|r", "d0u", "foo ba|r"),
    ("foo ba|r", "Ix<Esc>u", "foo ba|r"),
    ("foo b|ar", "viwdu", "foo b|ar"),
    ("foo ba|r", "vbcx<Esc>u", "foo ba|r"),
    ("foo ba|r", "vo0Uu", "foo ba|r"),
    ("a1\nb|1\nc1", "Vkdu", "a1\nb|1\nc1"),
    ("a1\nb|1\nc1", "vj<Esc>gvdu", "a1\nb1\nc|1"),
    ("a1\nb1\nc1\nd|1", "ddggu", "a1\nb1\nc1\nd|1"),
    ("a1\nb1\nc1\nd|1", ":1d<CR>u", "a1\nb1\nc1\nd|1"),
    // Redo goes there too when it is beside the changed lines, and otherwise
    // to the first of them, in the same column.
    ("foo ba|r baz", "diwu0<C-r>", "foo  b|az"),
    ("foo ba|r", "Ax<Esc>u0<C-r>", "foo ba|rx"),
    ("a1\nb|1\nc1", "oz<Esc>ugg<C-r>", "a1\nb|1\nz\nc1"),
    ("a1\nb|1\nc1\nd1", "ddugg<C-r>", "a1\nc|1\nd1"),
    ("a1\nb1\nc1\nd|1", ":1d<CR>u<C-r>", "b|1\nc1\nd1"),
    ("a1\nb1\nc1\nd|1", ":1d<CR>u0<C-r>", "|b1\nc1\nd1"),
    ("a1\nb1\nc1\nd|1", ":2s/b/x/<CR>u0<C-r>", "a1\n|x1\nc1\nd1"),
    ("a1\nb1\nc1\nd|1", ":3s/c/x/<CR>u0<C-r>", "a1\nb1\nx1\nd|1"),
    ("a1\nb1\nc1\nd|1", ":%s/1/2/<CR>ugg<C-r>", "a2\nb2\nc2\nd|2"),
    ("|ab cd ef", "wvawd", "ab |ef"),
    ("|a(b)", "lvi(y$p", "a(b)|b"),
    // Changing case puts the cursor where the operator began.
    ("foo b|ar", "gUU", "|FOO BAR"),
    ("  foo b|ar", "guu", "  |foo bar"),
    (" |  foo", "g~~", " |  FOO"),
    ("foo b|ar", "g??", "|sbb one"),
    ("  foo\n  b|ar", "gUip", "|  FOO\n  BAR"),
    ("  foo b|ar", "VU", "|  FOO BAR"),
    ("  foo\n  b|ar", "gUk", "  F|OO\n  BAR"),
    ("  foo\n  b|ar", "gU-", "  |FOO\n  BAR"),
    ("  f|oo\n  bar", "gUj", "  F|OO\n  BAR"),
    ("  f|oo\n  bar", "2gUU", "  F|OO\n  BAR"),
    ("foo b|ar", "guu.", "|foo bar"),
    // A count of lines from the last line fails.
    ("a\nb|c", "2dd", "a\nb|c"),
    ("a\n|b\nc", "5dd", "|a"),
    // A change that leaves the text the same is still a step to undo.
    ("|ab ab", "yiwwviwpu", "ab |ab"),
    ("a|b\nab", "yyVpu", "a|b\nab"),
    ("|ab", "rbrbu", "|bb"),
    ("|ab", "xguuu", "|b"),
    ("|ab", "x:s/b/b/<CR>u", "|b"),
    ("|ab", "xcwb<Esc>u", "|b"),
    ("|ab", "xia<BS><Esc>u", "|b"),
    ("|ab", "xi<Esc>u", "|ab"),
    ("|ab", "xqqguuqu", "|b"),
    ("|ab", "xguu.uu", "|b"),
    ("ab c|d\nx", "guuGu<C-r>", "ab c|d\nx"),
    ("a\nb\n|c", ":1s/a/a/<CR>u0<C-r>", "|a\nb\nc"),
    // No bracket on the line: `%` fails. (Neovim's matchit plugin differs.)
    ("foo b|ar", "d%", "foo b|ar"),
    ("a|b (c)", "d%", "|a"),
    // Backspace in an indent removes one level of it.
    ("  |foo", "I<BS>x<Esc>", "|xfoo"),
    ("    |foo", "I<BS>x<Esc>", "  |xfoo"),
    ("     |foo", "I<BS>x<Esc>", "    |xfoo"),
    ("    fo|o", "I<BS><BS>x<Esc>", "|xfoo"),
    ("    |foo", "I<C-h>x<Esc>", "  |xfoo"),
    ("    |foo", "o<BS>x<Esc>", "    foo\n  |x"),
    ("  a  |b", "i<BS>x<Esc>", "  a |xb"),
    ("a\n|  b", "i<BS>x<Esc>", "a|x  b"),
    ("     |foo\n    bar", "I<BS>x<Esc>j.", "    xfoo\n  |xbar"),
    ("    |foo", "I<BS>x<Esc>u", "    |foo"),
    // Moving the cursor while typing starts a new step to undo. `.` moves too.
    (
        "|abc def\nghi jkl",
        "ix<Right>y<Esc>u",
        "xa|bc def\nghi jkl",
    ),
    (
        "|abc def\nghi jkl",
        "ix<Right>y<Esc>uu",
        "|abc def\nghi jkl",
    ),
    (
        "|abc def\nghi jkl",
        "ix<Right>y<Esc>uu<C-r>",
        "|xabc def\nghi jkl",
    ),
    (
        "|abc def\nghi jkl",
        "ix<Right>y<Esc>uu<C-r><C-r>",
        "xa|ybc def\nghi jkl",
    ),
    ("|abc def\nghi jkl", "ix<Down>y<Esc>u", "xabc def\ng|hi jkl"),
    ("|abc def\nghi jkl", "ix<End><Esc>u", "|abc def\nghi jkl"),
    (
        "|abc def\nghi jkl",
        "ixz<Left>yw<Esc>.",
        "xyxy|wzwzabc def\nghi jkl",
    ),
    (
        "|abc def\nghi jkl",
        "ix<Right>y<Esc>.",
        "xaxy|ybc def\nghi jkl",
    ),
    (
        "|abc def\nghi jkl",
        "ix<Down>y<Esc>0.",
        "xabc def\nx|ygyhi jkl",
    ),
    (
        "|abc def\nghi jkl",
        "ix<Right>y<Esc>.u",
        "xa|ybc def\nghi jkl",
    ),
    (
        "|abc def\nghi jkl",
        "3ix<Left>y<Esc>",
        "|yxabc def\nghi jkl",
    ),
    ("|abc", "3ox<Left>y<Esc>", "abc\n|yx"),
    (
        "|abc def\nghi jkl",
        "cwxz<Left>y<Esc>w.",
        "xyz x|yz\nghi jkl",
    ),
    (
        "|abc def\nghi jkl",
        "Rxz<Right>y<Esc>u",
        "xzc| def\nghi jkl",
    ),
    (
        "|abc def\nghi jkl",
        "ix<Right>y<Esc>\".p",
        "xay|ybc def\nghi jkl",
    ),
    ("  |ab", "o<Up><Esc>", " | ab\n"),
    ("  |ab", "o<Left><Esc>", "  ab\n|  "),
    ("|a\nb\nc", "A;<Left>x<Esc>j.j.", "ax;\nbx;\nc|x;"),
    ("|abc", "qqix<Right>y<Esc>q@qu", "xa|ybc"),
    // So does a command after Control-O, but `.` only types what came after.
    ("|abc def\nghi jkl", "ix<C-o>wy<Esc>u", "xabc |def\nghi jkl"),
    ("|abc def\nghi jkl", "ix<C-o>wy<Esc>uu", "|abc def\nghi jkl"),
    (
        "|abc def\nghi jkl",
        "ix<C-o>xy<Esc>uu",
        "x|abc def\nghi jkl",
    ),
    (
        "|abc def\nghi jkl",
        "ix<C-o>wy<Esc>.",
        "xabc |yydef\nghi jkl",
    ),
    ("|abc def\nghi jkl", "ix<C-o>x<Esc>.", "|bc def\nghi jkl"),
    (
        "|abc def\nghi jkl",
        "3ix<C-o>ly<Esc>",
        "xa|ybc def\nghi jkl",
    ),
    (
        "|abc def\nghi jkl",
        "ix<C-o>xy<Esc>uuu",
        "|abc def\nghi jkl",
    ),
    ("|abc def", "Rx<C-o>ly<Esc>", "xb|y def"),
    ("  |ab\ncd", "o<C-o>hy<Esc>", "  ab\n|y\ncd"),
    ("|ab", "ix<C-o>x<Esc>u", "x|ab"),
    ("|ab\ncd", "A<C-o>x!<Esc>", "a|!\ncd"),
    ("abc |def", "ixz<Left><C-u>y<Esc>", "abc |yzdef"),
    ("  a\n  b|c", "Vku", "  |a\n  bc"),
    // Lines pasted over the last one.
    ("|a\nb", "yyjVp", "a\n|a"),
    ("|a\nb\nc", "yyjVjp", "a\n|a"),
];

struct Clipboard(Option<String>);

impl Host for Clipboard {
    fn clipboard(&mut self) -> Option<String> {
        self.0.clone()
    }
    fn set_clipboard(&mut self, text: &str) {
        self.0 = Some(text.to_owned());
    }
}

fn split(marked: &str) -> (String, usize) {
    let at = marked.find('|').unwrap_or(0);
    (marked.replacen('|', "", 1), at)
}

fn mark(text: &str, cursor: usize) -> String {
    let mut out = text.to_owned();
    out.insert(cursor.min(text.len()), '|');
    out
}

fn run(start: &str, keys: &str) -> (String, Vim) {
    let (text, cursor) = split(start);
    let mut buf = Buffer::new(text, cursor);
    let mut vim = Vim::new().handle_typing(true);
    vim.start(&buf);
    for k in key::parse(keys) {
        vim.key(k, &mut buf, &mut NoHost);
    }
    (mark(&buf.text, buf.cursor), vim)
}

#[test]
fn every_case_does_what_vim_does() {
    let mut wrong = Vec::new();
    for (start, keys, expected) in CASES {
        let (got, vim) = run(start, keys);
        if got != *expected {
            wrong.push(format!(
                "{start:?} + {keys}\n   expected {expected:?}\n   got      {got:?}"
            ));
        } else if vim.mode() != Mode::Normal {
            wrong.push(format!("{start:?} + {keys}: left in {:?}", vim.mode()));
        }
    }
    assert!(
        wrong.is_empty(),
        "{} of {} cases differ:\n{}",
        wrong.len(),
        CASES.len(),
        wrong.join("\n")
    );
}

/// The same cases in Neovim, when it is installed.
#[test]
fn neovim_agrees_with_every_case() {
    let Ok(output) = Command::new("nvim").arg("--version").output() else {
        eprintln!("Neovim isn't installed: the cases weren't checked against it");
        return;
    };
    assert!(output.status.success());
    let dir = scratch_dir();
    let cases: Vec<serde_json::Value> = CASES
        .iter()
        .map(|(start, keys, _)| {
            let (text, cursor) = split(start);
            let row = text[..cursor].matches('\n').count();
            let col = cursor - text[..cursor].rfind('\n').map_or(0, |i| i + 1);
            serde_json::json!({
                "lines": text.split('\n').collect::<Vec<_>>(),
                "row": row,
                "col": col,
                "keys": keys,
            })
        })
        .collect();
    let input = dir.join("cases.json");
    let out = dir.join("results.json");
    let script = dir.join("run.lua");
    std::fs::write(&input, serde_json::to_string(&cases).unwrap()).unwrap();
    std::fs::write(&script, NEOVIM_SCRIPT).unwrap();
    let status = Command::new("nvim")
        .args([
            "--headless",
            "--clean",
            "--noplugin",
            "-n",
            "-i",
            "NONE",
            "-l",
        ])
        .arg(&script)
        .arg(&input)
        .arg(&out)
        .output()
        .unwrap();
    assert!(
        status.status.success(),
        "Neovim failed: {}",
        String::from_utf8_lossy(&status.stderr)
    );
    let results: Vec<serde_json::Value> =
        serde_json::from_str(&std::fs::read_to_string(&out).unwrap()).unwrap();
    let mut wrong = Vec::new();
    for ((start, keys, expected), result) in CASES.iter().zip(&results) {
        let lines: Vec<&str> = result["lines"]
            .as_array()
            .unwrap()
            .iter()
            .map(|l| l.as_str().unwrap())
            .collect();
        let text = lines.join("\n");
        let row = usize::try_from(result["row"].as_u64().unwrap()).unwrap();
        let col = usize::try_from(result["col"].as_u64().unwrap()).unwrap();
        let line_start: usize = lines[..row].iter().map(|l| l.len() + 1).sum();
        let got = mark(&text, line_start + col.min(lines[row].len()));
        if got != *expected {
            wrong.push(format!(
                "{start:?} + {keys}\n   expected {expected:?}\n   neovim   {got:?}"
            ));
        }
    }
    let _ = std::fs::remove_dir_all(&dir);
    assert!(
        wrong.is_empty(),
        "Neovim differs on {} of {} cases:\n{}",
        wrong.len(),
        CASES.len(),
        wrong.join("\n")
    );
}

fn scratch_dir() -> PathBuf {
    let dir = std::env::temp_dir().join(format!("butter-vim-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// Runs each case on a fresh buffer with Butter's indent settings.
const NEOVIM_SCRIPT: &str = r#"
local cases = vim.json.decode(io.open(arg[1]):read("a"))
local results = {}
vim.o.shiftwidth = 2
vim.o.expandtab = true
vim.o.more = false
vim.o.report = 9999
for _, c in ipairs(cases) do
  vim.cmd("enew!")
  vim.bo.undolevels = -1
  vim.api.nvim_buf_set_lines(0, 0, -1, false, c.lines)
  vim.bo.undolevels = 1000
  vim.api.nvim_win_set_cursor(0, {c.row + 1, c.col})
  for _, r in ipairs(vim.split('"abcdefghijklmnopqrstuvwxyz0123456789-', '')) do
    vim.fn.setreg(r, '')
  end
  vim.fn.setreg('/', '')
  local keys = vim.api.nvim_replace_termcodes(c.keys, true, false, true)
  pcall(vim.api.nvim_feedkeys, keys, "xt", false)
  if vim.api.nvim_get_mode().mode ~= "n" then
    vim.api.nvim_feedkeys(vim.api.nvim_replace_termcodes("<Esc>", true, false, true), "xt", false)
  end
  local pos = vim.api.nvim_win_get_cursor(0)
  table.insert(results, {
    lines = vim.api.nvim_buf_get_lines(0, 0, -1, false),
    row = pos[1] - 1,
    col = pos[2],
  })
end
io.open(arg[2], "w"):write(vim.json.encode(results))
"#;

// ----- What Neovim can't check -----

#[test]
fn the_plus_register_is_the_system_clipboard() {
    let mut buf = Buffer::new("foo bar", 0);
    let mut vim = Vim::new();
    vim.start(&buf);
    let mut clipboard = Clipboard(None);
    for k in key::parse("\"+yiw") {
        vim.key(k, &mut buf, &mut clipboard);
    }
    assert_eq!(clipboard.0.as_deref(), Some("foo"));
    clipboard.0 = Some("line\n".to_owned());
    for k in key::parse("\"+p") {
        vim.key(k, &mut buf, &mut clipboard);
    }
    assert_eq!(buf.text, "foo bar\nline");
}

/// Neovim 0.13 itself types into the middle of the letter for `vA`.
#[test]
fn a_selection_can_end_in_a_letter_of_several_bytes() {
    let cases = [
        ("|é b", "vAx<Esc>", "é|x b"),
        ("|aé b", "vlAx<Esc>", "aé|x b"),
        ("|é b", "yiwwviwp", "é |é"),
        ("|日本", "vld", "|"),
        ("|日本 x", "ylvp", "|日本 x"),
    ];
    for (start, keys, expected) in cases {
        assert_eq!(run(start, keys).0, expected, "{start:?} + {keys}");
    }
}

#[test]
fn colon_commands_ask_the_editor() {
    let cases = [
        (":w<CR>", Some(Request::Save)),
        (":wq<CR>", Some(Request::SaveAndLeave)),
        (":x<CR>", Some(Request::SaveAndLeave)),
        ("ZZ", Some(Request::SaveAndLeave)),
        (":q<CR>", Some(Request::Leave)),
        (":q!<CR>", Some(Request::RevertAndLeave)),
        ("ZQ", Some(Request::RevertAndLeave)),
        (":noh<CR>", None),
    ];
    for (keys, expected) in cases {
        let mut buf = Buffer::new("x", 0);
        let mut vim = Vim::new();
        let mut last = None;
        for k in key::parse(keys) {
            last = vim.key(k, &mut buf, &mut NoHost).request;
        }
        assert_eq!(last, expected, "{keys}");
    }
}

#[test]
fn insert_mode_typing_goes_to_the_editor() {
    let mut buf = Buffer::new("ab", 0);
    let mut vim = Vim::new();
    vim.start(&buf);
    assert!(!vim.key(Key::Char('i'), &mut buf, &mut NoHost).pass_through);
    assert!(vim.key(Key::Char('x'), &mut buf, &mut NoHost).pass_through);
    // Control keys stay with Vim: Control-W deletes a word, not a tab.
    assert!(!vim.key(Key::Ctrl('w'), &mut buf, &mut NoHost).pass_through);
    // The editor typed "xy"; Escape ends the insert as one change.
    buf.text = "xyab".to_owned();
    buf.cursor = 2;
    vim.key(Key::Esc, &mut buf, &mut NoHost);
    assert_eq!(buf.cursor, 1);
    vim.key(Key::Char('u'), &mut buf, &mut NoHost);
    assert_eq!(buf.text, "ab");
    // `.` types it again without the editor.
    vim.key(Key::Char('.'), &mut buf, &mut NoHost);
    assert_eq!(buf.text, "xyab");
}

#[test]
fn the_status_shows_what_is_being_typed() {
    let mut buf = Buffer::new("one two", 0);
    let mut vim = Vim::new();
    for k in key::parse("\"a2d") {
        vim.key(k, &mut buf, &mut NoHost);
    }
    assert_eq!(vim.status().keys, "\"a2d");
    for k in key::parse("<Esc>qq:s/o") {
        vim.key(k, &mut buf, &mut NoHost);
    }
    let status = vim.status();
    assert_eq!(status.recording, Some('q'));
    assert_eq!(status.command_line.as_deref(), Some(":s/o"));
    for k in key::parse("<CR>/zzz<CR>") {
        vim.key(k, &mut buf, &mut NoHost);
    }
    assert_eq!(
        vim.status().message.as_deref(),
        Some("E486: Pattern not found: zzz")
    );
}

#[test]
fn searches_stay_highlighted_until_noh() {
    let mut buf = Buffer::new("a x a x", 0);
    let mut vim = Vim::new();
    for k in key::parse("/x<CR>") {
        vim.key(k, &mut buf, &mut NoHost);
    }
    assert_eq!(vim.highlights(&buf.text), [2..3, 6..7]);
    for k in key::parse(":noh<CR>") {
        vim.key(k, &mut buf, &mut NoHost);
    }
    assert_eq!(
        vim.highlights(&buf.text),
        Vec::<std::ops::Range<usize>>::new()
    );
    assert_eq!(vim.selection(&buf), None);
    for k in key::parse("vl") {
        vim.key(k, &mut buf, &mut NoHost);
    }
    assert_eq!(vim.selection(&buf), Some(2..4));
}

#[test]
fn a_mouse_selection_becomes_visual() {
    let mut buf = Buffer::new("one two three", 0);
    let mut vim = Vim::new();
    vim.start(&buf);
    vim.select(&mut buf, 4..7);
    assert_eq!(vim.mode(), Mode::Visual);
    assert_eq!(vim.selection(&buf), Some(4..7));
    vim.key(Key::Char('d'), &mut buf, &mut NoHost);
    assert_eq!(buf.text, "one  three");
    assert_eq!(vim.mode(), Mode::Normal);
}
