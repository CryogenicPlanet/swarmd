// The ten features. `ask` goes into the prompt. `tests` are hidden: [Markdown, HTML], with only this option on.
const p = (s) => `<p>${s}</p>`;
export default {
  highlight: { ask: '`==text==` becomes `<mark>text</mark>`. The text is itself parsed as inline Markdown. It can\'t be empty, and can\'t start or end with a space.', tests: [
    ['a ==b== c', p('a <mark>b</mark> c')], ['==a *b* c==', p('<mark>a <em>b</em> c</mark>')], ['==a== and ==b==', p('<mark>a</mark> and <mark>b</mark>')],
    ['`==a==`', p('<code>==a==</code>')], ['a == b == c', p('a == b == c')], ['# ==a==', '<h1><mark>a</mark></h1>'], ['word==b==', p('word<mark>b</mark>')]] },
  superscript: { ask: '`^text^` becomes `<sup>text</sup>`. The text is itself parsed as inline Markdown. It can\'t be empty, and can\'t contain spaces.', tests: [
    ['x^2^', p('x<sup>2</sup>')], ['x^*n*^ y', p('x<sup><em>n</em></sup> y')], ['a^1^ b^2^', p('a<sup>1</sup> b<sup>2</sup>')],
    ['`x^2^`', p('<code>x^2^</code>')], ['a ^ b ^ c', p('a ^ b ^ c')], ['- x^2^', '<ul><li>x<sup>2</sup></li></ul>']] },
  subscript: { ask: '`~text~` becomes `<sub>text</sub>`. The text is itself parsed as inline Markdown. It can\'t be empty, and can\'t contain spaces. `~~text~~` still becomes `<del>text</del>`.', tests: [
    ['H~2~O', p('H<sub>2</sub>O')], ['x~*n*~ y', p('x<sub><em>n</em></sub> y')], ['~~a~~', p('<del>a</del>')], ['H~2~O ~~a b~~', p('H<sub>2</sub>O <del>a b</del>')],
    ['`H~2~O`', p('<code>H~2~O</code>')], ['a ~ b ~ c', p('a ~ b ~ c')]] },
  insert: { ask: '`++text++` becomes `<ins>text</ins>`. The text is itself parsed as inline Markdown. It can\'t be empty, and can\'t start or end with a space.', tests: [
    ['a ++b++ c', p('a <ins>b</ins> c')], ['++a **b** c++', p('<ins>a <strong>b</strong> c</ins>')], ['++a++ and ++b++', p('<ins>a</ins> and <ins>b</ins>')],
    ['`++a++`', p('<code>++a++</code>')], ['a ++ b ++ c', p('a ++ b ++ c')], ['word++b++', p('word<ins>b</ins>')]] },
  spoiler: { ask: '`||text||` becomes `<span class="spoiler">text</span>`. The text is itself parsed as inline Markdown. It can\'t be empty, and can\'t start or end with a space.', tests: [
    ['a ||b|| c', p('a <span class="spoiler">b</span> c')], ['||a *b* c||', p('<span class="spoiler">a <em>b</em> c</span>')], ['||a|| and ||b||', p('<span class="spoiler">a</span> and <span class="spoiler">b</span>')],
    ['`||a||`', p('<code>||a||</code>')], ['a || b || c', p('a || b || c')], ['word||b||', p('word<span class="spoiler">b</span>')]] },
  mentions: { ask: '`@name` becomes `<a class="mention" href="/users/name">@name</a>`. A name is made of letters, digits, `-` and `_`. It\'s not a mention when a letter or a digit comes right before the `@`.', tests: [
    ['hi @ann!', p('hi <a class="mention" href="/users/ann">@ann</a>!')], ['@a-b_1 x', p('<a class="mention" href="/users/a-b_1">@a-b_1</a> x')], ['(@ann)', p('(<a class="mention" href="/users/ann">@ann</a>)')],
    ['`@ann`', p('<code>@ann</code>')], ['foo@bar', p('foo@bar')], ['a @ b', p('a @ b')], ['*@ann*', p('<em><a class="mention" href="/users/ann">@ann</a></em>')]] },
  emoji: { on: { smile: '😄', '+1': '👍' }, ask: 'The option is an object with names and characters, such as `{ smile: "😄", "+1": "👍" }`. `:smile:` becomes `😄`. A name that isn\'t in the object stays as it was written.', tests: [
    ['hi :smile:', p('hi 😄')], [':+1: ok', p('👍 ok')], [':smile::smile:', p('😄😄')], [':nope: x', p(':nope: x')], ['`:smile:`', p('<code>:smile:</code>')], ['at 10:30: ok', p('at 10:30: ok')], ['**a:smile:**', p('<strong>a😄</strong>')]] },
  math: { ask: '`$x$` becomes `<span class="math">x</span>`. The opening `$` can\'t be followed by a space, and the closing `$` can\'t come after a space or before a digit. A block that starts with a line `$$` and ends with a line `$$` becomes `<div class="math">`, the lines between them, `</div>`. The math isn\'t parsed as Markdown, only escaped as HTML.', tests: [
    ['a $x$ b', p('a <span class="math">x</span> b')], ['$a*b*c$', p('<span class="math">a*b*c</span>')], ['$a<b$', p('<span class="math">a&lt;b</span>')], ['costs $5 or $10', p('costs $5 or $10')],
    ['$$\nx*y*z\n$$', '<div class="math">x*y*z</div>'], ['a\n\n$$\nx<1\n$$\n\nb', '<p>a</p><div class="math">x&lt;1</div><p>b</p>'], ['`$x$`', p('<code>$x$</code>')]] },
  wikilinks: { ask: '`[[Page]]` becomes `<a class="wikilink" href="Page">Page</a>`, and `[[Page|label]]` becomes `<a class="wikilink" href="Page">label</a>`. The page name is percent-encoded in the `href`, and both are escaped as HTML, but not parsed as Markdown.', tests: [
    ['see [[Home]].', p('see <a class="wikilink" href="Home">Home</a>.')], ['[[Home|the *start*]]', p('<a class="wikilink" href="Home">the *start*</a>')], ['[[My Page]]', p('<a class="wikilink" href="My%20Page">My Page</a>')],
    ['[[A]] [[B]]', p('<a class="wikilink" href="A">A</a> <a class="wikilink" href="B">B</a>')], ['`[[A]]`', p('<code>[[A]]</code>')], ['[a](b)', p('<a href="b">a</a>')], ['[[A|x<y]]', p('<a class="wikilink" href="A">x&lt;y</a>')]] },
  callouts: { ask: 'A blockquote whose first line is only `[!NOTE]`, `[!TIP]` or `[!WARNING]` becomes `<div class="callout callout-note">` (or `callout-tip`, `callout-warning`), the rest of the quote parsed as Markdown, `</div>`. Every other blockquote stays a blockquote.', tests: [
    ['> [!NOTE]\n> hi', '<div class="callout callout-note"><p>hi</p></div>'], ['> [!WARNING]\n> a *b*\n>\n> c', '<div class="callout callout-warning"><p>a <em>b</em></p><p>c</p></div>'], ['> [!TIP]\n> - a\n> - b', '<div class="callout callout-tip"><ul><li>a</li><li>b</li></ul></div>'],
    ['> hi', '<blockquote><p>hi</p></blockquote>'], ['> [!OTHER]\n> hi', '<blockquote><p>[!OTHER]hi</p></blockquote>'], ['> [!NOTE] hi', '<blockquote><p>[!NOTE] hi</p></blockquote>']] },
};
