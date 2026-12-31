<?php
// Pack PHP's built-in functions, classes and constants for perl-lsp.
//
//   git clone --depth 1 -b v2026.3.1 https://github.com/JetBrains/phpstorm-stubs /tmp/stubs
//   php scripts/vendor-php-builtins.php /tmp/stubs v2026.3.1 | zstd -19 --long=27 > vendored/builtins/php.zst
//
// JetBrains' stubs (Apache 2.0) are PHP source that says in attributes and
// doc comments which PHP version each declaration is for:
//
//   #[PhpStormStubsElementAvailable(from: '8.3')]
//   #[LanguageLevelTypeAware(['8.4' => 'static'], default: 'static|false')]
//   public function modify(#[LanguageLevelTypeAware(['8.0' => 'string'], default: '')] $modifier) {}
//
// They say `callable` and `array` of a function whose answer is made of what it
// is passed. scripts/php-builtin-docs.php says the rest of the common ones, and
// its tags go into their comments, spelled `@phpstan-` as a comment that says
// more than plain PHP spells it.
//
// This writes the plain PHP one version sees, so the server reads a built-in
// like any other source and knows nothing of those marks:
//
//   public function modify(string $modifier): static {}
//
// Output: a header line and the versions it holds, then each distinct file once (`file <id> <bytes>`, a
// line of the classes it declares, `;` its functions, `;` its constants, `;`
// its methods as `Class.name`, its text), then each version with the files it
// has (`version 8.3`, `<id> <path>` lines, a blank line).

const VERSIONS = ['7.4', '8.0', '8.1', '8.2', '8.3', '8.4', '8.5'];

// The extensions php-src ships, whose `@since` names a PHP version. Another
// extension's names its own.
const CORE = ['Core', 'FFI', 'PDO', 'Phar', 'Reflection', 'SPL', 'SimpleXML', 'Zend OPcache', 'bcmath', 'bz2',
    'calendar', 'com_dotnet', 'ctype', 'curl', 'date', 'dba', 'dom', 'enchant', 'exif', 'fileinfo', 'filter', 'ftp',
    'gd', 'gettext', 'gmp', 'hash', 'iconv', 'intl', 'json', 'ldap', 'libxml', 'mbstring', 'mysqli', 'odbc',
    'openssl', 'pcntl', 'pcre', 'pgsql', 'posix', 'random', 'readline', 'session', 'shmop', 'snmp', 'soap', 'sockets',
    'sodium', 'sqlite3', 'standard', 'superglobals', 'sysvmsg', 'sysvsem', 'sysvshm', 'tidy', 'tokenizer', 'uri',
    'xml', 'xmlreader', 'xmlwriter', 'xsl', 'zip', 'zlib'];

// How the stubs spell a name that is also a word of the language.
const PLACEHOLDER = 'PS_UNRESERVE_PREFIX_';

/** The tags of each function and class scripts/php-builtin-docs.php says more of. */
function documented(): array
{
    preg_match_all('~/\*\*((?:(?!\*/).)*)\*/\s*(?:function (\w+)\(\)|class (\w+));~s', file_get_contents(__DIR__ . '/php-builtin-docs.php'), $m, PREG_SET_ORDER);
    $tags = [];
    foreach ($m as $said) {
        [$doc, $name] = [$said[1], end($said)];
        preg_match_all('/@(\w+.*?)\s*$/m', $doc, $lines);
        $tags[$name] = array_map(fn($t) => "* @phpstan-$t\n ", $lines[1]);
    }
    return $tags;
}

const SKIP = [T_WHITESPACE, T_COMMENT];
const MODIFIERS = [T_PUBLIC, T_PROTECTED, T_PRIVATE, T_STATIC, T_ABSTRACT, T_FINAL, T_VAR, T_READONLY];

/** One file read for one version: edits to its text and the names it keeps. */
final class Reader
{
    /** @var PhpToken[] */
    private array $t;
    /** @var array<int, array{int, string}> start => [end, replacement] */
    private array $edits = [];
    /** @var string[] */
    public array $classes = [];
    /** @var string[] functions and constants */
    public array $functions = [];
    public array $constants = [];
    /** @var string[] `Class.name` */
    public array $methods = [];
    /** @var array<string, string> alias => JetBrains attribute */
    private array $jb = [];
    private string $ns = '';
    /** @var array<string, true> the documented names this file declares */
    public array $said = [];

    public function __construct(private string $src, private string $v, private bool $core, private array $docs)
    {
        $this->t = PhpToken::tokenize($src);
        preg_match_all('/^[ \t]*use JetBrains\\\\PhpStorm\\\\(?:Internal\\\\)?(\w+)(?: as (\w+))?;/m', $src, $m, PREG_SET_ORDER);
        foreach ($m as $u) {
            $this->jb[$u[2] ?? $u[1]] = $u[1];
        }
    }

    public function text(): string
    {
        $this->body(0, count($this->t), null);
        ksort($this->edits);
        $out = '';
        $at = 0;
        foreach ($this->edits as $start => [$end, $with]) {
            if ($start < $at) {
                continue; // inside something dropped
            }
            $out .= substr($this->src, $at, $start - $at) . $with;
            $at = $end;
        }
        $out .= substr($this->src, $at);
        $out = str_replace(PLACEHOLDER, '', $out);
        $out = preg_replace('/^[ \t]*use JetBrains\\\\[^;]*;\n/m', '', $out);
        // PHP's `iterable` is no class to extend.
        $out = str_replace(' extends iterable {', ' {', preg_replace('/^ \* @template-extends iterable<.*\n/m', '', $out));
        return preg_replace("/[ \t]+$/m", '', preg_replace("/\n[ \t]*\n(?:[ \t]*\n)+/", "\n\n", $out));
    }

    private function edit(int $start, int $end, string $with): void
    {
        $this->edits[$start] = [max($end, $this->edits[$start][0] ?? 0), $with . ($this->edits[$start][1] ?? '')];
    }

    private function pos(int $i): int
    {
        return isset($this->t[$i]) ? $this->t[$i]->pos : strlen($this->src);
    }

    /** The token past the bracket that closes the one at $i. */
    private function past(int $i): int
    {
        for ($depth = 0; $i < count($this->t); $i++) {
            $k = $this->t[$i];
            if (in_array($k->text, ['(', '[', '{', '${'], true) || $k->is([T_ATTRIBUTE, T_CURLY_OPEN])) {
                $depth++;
            } elseif (in_array($k->text, [')', ']', '}'], true) && --$depth === 0) {
                return $i + 1;
            }
        }
        throw new RuntimeException('unclosed bracket');
    }

    private function next(int $i): int
    {
        while (isset($this->t[$i]) && $this->t[$i]->is(SKIP)) {
            $i++;
        }
        return $i;
    }

    /** The token at or past $i that is $text, over nested brackets. */
    private function until(int $i, string $text): int
    {
        while ($this->t[$i]->text !== $text) {
            $i = in_array($this->t[$i]->text, ['(', '[', '{'], true) ? $this->past($i) : $i + 1;
        }
        return $i;
    }

    /**
     * The JetBrains attributes in the group at $i, by name, with the source
     * of their arguments. The group goes from the text when it holds no
     * other.
     */
    private function attributes(int $i, int $end): array
    {
        $found = [];
        $others = false;
        for ($j = $this->next($i + 1); $j < $end - 1; $j = $this->next($j)) {
            $name = $this->t[$j]->text;
            $last = basename(str_replace('\\', '/', $name));
            $j = $this->next($j + 1);
            $args = '';
            if ($this->t[$j]->text === '(') {
                $close = $this->past($j);
                $args = substr($this->src, $this->pos($j), $this->pos($close) - $this->pos($j));
                $j = $this->next($close);
            }
            $jb = str_contains($name, 'JetBrains') ? $last : ($this->jb[$name] ?? null);
            $jb === null ? $others = $others || !str_starts_with($name, 'Attributes\\') : $found[$jb] = $args;
            if ($this->t[$j]->text === ',') {
                $j++;
            }
        }
        if (!$others) {
            $stop = $this->t[$end]->is(T_WHITESPACE) ? $end + 1 : $end;
            $this->edit($this->pos($i), $this->pos($stop), '');
        }
        return $found;
    }

    /** Whether this version has the element the marks stand on. */
    private function has(array $attributes, ?string $doc): bool
    {
        if (isset($attributes['PhpStormStubsElementAvailable'])) {
            $args = $attributes['PhpStormStubsElementAvailable'];
            $q = '[\'"]([\d.]+)[\'"]';
            $from = preg_match("/(?:from:\s*|^\(\s*)$q/", $args, $m) ? $m[1] : null;
            $to = preg_match("/(?:to:\s*|^\(\s*[^,:]*,\s*)$q/", $args, $m) ? $m[1] : null;
            if (($from && version_compare($this->v, $this->minor($from), '<')) || ($to && version_compare($this->v, $this->minor($to), '>'))) {
                return false;
            }
        }
        if ($this->core && $doc !== null) {
            if (preg_match('/@since\s+(\d+\.\d+)/', $doc, $m) && version_compare($this->v, $m[1], '<')) {
                return false;
            }
            if (preg_match('/@removed\s+(\d+\.\d+)/', $doc, $m) && version_compare($this->v, $m[1], '>=')) {
                return false;
            }
        }
        return true;
    }

    private function minor(string $v): string
    {
        return implode('.', array_slice(explode('.', $v . '.0'), 0, 2));
    }

    /**
     * The type this version has there: null where the marks say nothing, ''
     * where they say it has none PHP can write.
     */
    private function type(array $attributes): ?string
    {
        if (isset($attributes['NoReturn'])) {
            return 'never';
        }
        if (!isset($attributes['LanguageLevelTypeAware'])) {
            return null;
        }
        $args = $attributes['LanguageLevelTypeAware'];
        $type = preg_match('/default:\s*([\'"])(.*?)\1/s', $args, $m) ? $m[2] : '';
        $best = '0';
        preg_match_all('/[\'"]([\d.]+)[\'"]\s*=>\s*([\'"])(.*?)\2/s', $args, $m, PREG_SET_ORDER);
        foreach ($m as [, $from, , $named]) {
            if (version_compare($from, $this->v, '<=') && version_compare($from, $best, '>')) {
                [$best, $type] = [$from, $named];
            }
        }
        $type = str_replace(['\\\\', ' '], ['\\', ''], $type);
        $writable = $type !== '' && preg_match('/^\??[\\\\\w]+(?:[|&][\\\\\w]+)*$/', $type) && !preg_match('/\b(resource|integer|boolean|double)\b/i', $type);
        return $writable ? $type : '';
    }

    /**
     * The parameters between the parentheses at $open and before $close:
     * each one taken by reference, with its type here.
     *
     * @return array<string, string>
     */
    private function parameters(int $open, int $close): array
    {
        $left = [];
        for ($i = $open + 1; $i < $close;) {
            $start = $i;
            $attributes = [];
            $type = null;
            $var = null;
            for (; $i < $close && $this->t[$i]->text !== ','; ) {
                $k = $this->t[$i];
                if ($k->is(T_ATTRIBUTE)) {
                    $end = $this->past($i);
                    $attributes += $this->attributes($i, $end);
                    $i = $end;
                    continue;
                }
                if ($var === null && $k->is(T_VARIABLE)) {
                    $var = $i;
                } elseif ($var === null && $type === null && !$k->is([...SKIP, ...MODIFIERS, T_DOC_COMMENT, T_ELLIPSIS]) && !str_starts_with($k->text, '&')) {
                    $type = $i;
                }
                $i = in_array($k->text, ['(', '[', '{'], true) ? $this->past($i) : $i + 1;
            }
            $stop = min($i + 1, $close);
            if ($var !== null && !$this->has($attributes, null)) {
                $this->edit($this->pos($start), $this->pos($stop), '');
            } elseif ($var !== null) {
                $now = $this->type($attributes);
                $this->retype($type, $var, $now);
                for ($before = $var - 1; $this->t[$before]->is(SKIP); $before--);
                if (str_starts_with($this->t[$before]->text, '&')) {
                    $left[$this->t[$var]->text] = $now ?? ($type === null ? '' : $this->t[$type]->text);
                }
            }
            $i = $stop;
        }
        return $left;
    }

    /** Write $now in place of the type at $type, before the token $var. */
    private function retype(?int $type, int $var, ?string $now): void
    {
        if ($now === null || ($now === '' && $type === null)) {
            return;
        }
        // `&`, `...` and the space before them stay.
        for ($to = $var; $this->t[$to - 1]->is([T_WHITESPACE, T_ELLIPSIS]) || str_starts_with($this->t[$to - 1]->text, '&'); $to--);
        if ($type !== null) {
            $this->edit($this->pos($type), $this->pos($to), $now);
        } else {
            while ($to < $var && $this->t[$to]->is(T_WHITESPACE)) {
                $to++;
            }
            $this->edit($this->pos($to), $this->pos($to), "$now ");
        }
    }

    /**
     * Add `$name`'s tags to the comment `$doc` at `$start`, or write one. A
     * stub has no body to say what it leaves in a parameter of `$left`, so
     * the type the parameter is said to have does; one a tag speaks for
     * already says so there, or is left as it was passed.
     *
     * @param array<string, string> $left
     */
    private function document(string $name, int $start, ?string $doc, array $left = []): void
    {
        $said = $this->docs[$this->ns . $name] ?? [];
        if ($said) {
            $this->said[$name] = true;
            $left = [];
        }
        foreach ($left as $var => $type) {
            $var = preg_quote($var);
            if (preg_match("/@param\s+([\\\\\w|?\[\]]+)\s+&?$var\b/", $doc ?? '', $m)) {
                $type = $m[1];
            }
            $type = implode('|', array_filter(explode('|', ltrim($type, '?')), fn($t) => $t !== 'null')) ?: 'mixed';
            $said[] = "* @phpstan-param-out $type " . stripslashes($var) . "\n ";
        }
        $tags = implode('', $said);
        if ($tags === '') {
            return;
        }
        $at = $this->pos($start) + ($doc === null ? 0 : strlen($doc) - 2);
        $line = $doc !== null && str_contains($doc, "\n") ? '' : "\n ";
        $this->edit($at, $at, $doc === null ? "/**\n $tags*/\n" : $line . $tags);
    }

    /** The declarations from $i to $end, members of $class when it names one. */
    private function body(int $i, int $end, ?string $class): void
    {
        $start = $doc = $type = null;
        $attributes = [];
        $modified = false;
        $reset = function () use (&$start, &$doc, &$attributes, &$modified, &$type) {
            $start = $doc = $type = null;
            $attributes = [];
            $modified = false;
        };
        while ($i < $end) {
            $k = $this->t[$i];
            if ($k->is(SKIP)) {
                $i++;
                continue;
            }
            if ($k->is(T_DOC_COMMENT)) {
                $reset();
                [$start, $doc] = [$i++, $k->text];
                continue;
            }
            $start ??= $i;
            if ($k->is(T_ATTRIBUTE)) {
                $past = $this->past($i);
                $attributes += $this->attributes($i, $past);
                $i = $past;
                continue;
            }
            if ($k->is(MODIFIERS)) {
                [$modified, $i] = [true, $i + 1];
                continue;
            }
            // a name after `::` or `->` is no declaration
            $stop = $drop = null;
            if ($k->is(T_NAMESPACE)) {
                $j = $this->next($i + 1);
                $this->ns = $this->t[$j]->is([T_STRING, T_NAME_QUALIFIED]) ? $this->t[$j]->text . '\\' : '';
                if ($this->ns === '___PHPSTORM_HELPERS\\') {
                    // PhpStorm's own classes for `$this`, `static`, `object`
                    $end = $this->past($this->until($i, '{'));
                    $this->edit($this->pos($i), $this->pos($end), '');
                    $i = $end;
                    $reset();
                    continue;
                }
                while (!in_array($this->t[$i]->text, [';', '{'], true)) {
                    $i++;
                }
                $i++;
                $reset();
                continue;
            }
            if ($k->is([T_CLASS, T_INTERFACE, T_TRAIT, T_ENUM])) {
                $name = $this->t[$this->next($i + 1)]->text;
                $open = $this->until($i, '{');
                $stop = $this->past($open);
                if ($this->has($attributes, $doc)) {
                    $this->classes[] = $this->ns . $name;
                    $this->document($name, $start, $doc);
                    $this->body($open + 1, $stop - 1, $name);
                } else {
                    $drop = true;
                }
            } elseif ($k->is(T_FUNCTION)) {
                $open = $this->until($i, '(');
                for ($n = $open - 1; $this->t[$n]->is(SKIP); $n--);
                $close = $this->past($open);
                $colon = $this->next($close);
                $ret = $this->t[$colon]->text === ':' ? $this->next($colon + 1) : null;
                for ($brace = $close; !in_array($this->t[$brace]->text, ['{', ';'], true); $brace++);
                $stop = $this->t[$brace]->text === ';' ? $brace + 1 : $this->past($brace);
                // `isset`, `exit`, `array`: words of the language, not functions
                $word = $class === null && str_starts_with($this->t[$n]->text, PLACEHOLDER);
                if (!$word && $this->has($attributes, $doc)) {
                    $left = $this->parameters($open, $close - 1);
                    if ($class === null) {
                        $this->functions[] = $this->ns . $this->t[$n]->text;
                        $this->document($this->t[$n]->text, $start, $doc, $left);
                    } else {
                        $this->methods[] = "$this->ns$class.{$this->t[$n]->text}";
                        $this->document("$class.{$this->t[$n]->text}", $start, $doc, $left);
                    }
                    $now = $this->type($attributes);
                    if ($now !== null && ($now !== '' || $ret !== null)) {
                        $gap = $this->t[$brace]->text === '{' ? ' ' : '';
                        $this->edit($this->pos($close), $this->pos($brace), $now === '' ? $gap : ": $now$gap");
                    }
                } else {
                    $drop = true;
                }
            } elseif ($k->is([T_CONST, T_CASE])) {
                $stop = $this->until($i, ';') + 1;
                $eq = $i;
                while ($eq < $stop - 1 && $this->t[$eq]->text !== '=') {
                    $eq++;
                }
                for ($n = $eq - 1; $this->t[$n]->is(SKIP); $n--);
                $drop = !$this->has($attributes, $doc);
                $drop || $class !== null || $this->constants[] = $this->ns . $this->t[$n]->text;
            } elseif ($k->text === 'define' && $class === null) {
                $stop = $this->until($i, ';') + 1;
                $name = $this->t[$this->next($this->next($i + 1) + 1)]->text;
                $drop = !$this->has($attributes, $doc);
                $drop || $this->constants[] = trim(str_replace('\\\\', '\\', $name), "'\"");
            } elseif ($class !== null && $modified && $k->is(T_VARIABLE)) {
                $stop = $this->until($i, ';') + 1;
                $drop = !$this->has($attributes, $doc);
                $drop || $this->retype($type, $i, $this->type($attributes));
            } elseif ($class !== null && $modified) {
                [$type, $i] = [$type ?? $i, $i + 1];
                continue;
            }
            if ($stop === null) {
                $i = in_array($k->text, ['(', '['], true) ? $this->past($i) : $i + 1;
                $reset();
                continue;
            }
            if ($drop) {
                $this->edit($this->pos($start), $this->pos($stop), '');
            }
            $i = $stop;
            $reset();
        }
    }
}

[, $root, $release] = $argv + [null, null, null];
$root && $release || exit("usage: vendor-php-builtins.php <phpstorm-stubs checkout> <release>\n");
$files = [];
foreach (new RecursiveIteratorIterator(new RecursiveDirectoryIterator($root, FilesystemIterator::SKIP_DOTS)) as $f) {
    $rel = substr($f->getPathname(), strlen(rtrim($root, '/')) + 1);
    if (str_ends_with($rel, '.php') && str_contains($rel, '/') && !preg_match('~^(tests|meta|\.\w+)/~', $rel)) {
        $files[] = $rel;
    }
}
sort($files);
$docs = documented();
$said = [];
$ids = [];
$out = '';
$sets = '';
foreach (VERSIONS as $v) {
    $sets .= "version $v\n";
    foreach ($files as $rel) {
        $reader = new Reader(file_get_contents("$root/$rel"), $v, in_array(explode('/', $rel)[0], CORE, true), $docs);
        try {
            $text = $reader->text();
        } catch (Throwable $e) {
            fwrite(STDERR, "$rel ($v): {$e->getMessage()}\n");
            exit(1);
        }
        $said += $reader->said;
        $names = implode(';', array_map(fn($l) => implode(' ', array_unique($l)), [$reader->classes, $reader->functions, $reader->constants, $reader->methods]));
        if ($names === ';;;') {
            continue;
        }
        $key = md5($text);
        if (!isset($ids[$key])) {
            $ids[$key] = count($ids);
            $out .= "file {$ids[$key]} " . strlen($text) . "\n$names\n$text\n";
        }
        $sets .= "{$ids[$key]} $rel\n";
    }
    $sets .= "\n";
}
if ($missing = array_diff_key($docs, $said)) {
    fwrite(STDERR, 'nothing declares: ' . implode(' ', array_keys($missing)) . "\n");
    exit(1);
}
echo "perl-lsp builtins 1 jetbrains/phpstorm-stubs $release\n" . implode(' ', VERSIONS) . "\n$out$sets";
fwrite(STDERR, count($ids) . " files\n");
