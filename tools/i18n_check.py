"""Finds interface text that reaches the user without a translation.

The interface's catalogs are `assets/i18n/<language>.po`; a message missing
from one, left empty or marked fuzzy shows in English in that language
(fastframe-i18n compiles only finished messages). The check holds that:

- every literal passed to `youtfast_i18n`'s `gettext`, `format` or `ngettext`
  (under any `use … as` alias, such as `tr` and `trf`) in production code is
  translated in every catalog, with the same plural for `ngettext`;
- a blank line separates the entries of a catalog, which the compiler would
  otherwise join into one that translates neither message;
- every catalog translates every message any catalog has, which also covers
  messages the code looks up through a variable;
- no production widget shows a literal directly: a label, button, tooltip,
  window title, hint, checkbox, accessibility label or `RichText` whose text
  argument is a string literal, or a `format!` whose template carries words,
  instead of a translated string.

Words that read the same in every language (the product's name, key names)
are allowed in a widget literal; see `UNTRANSLATED_WORDS`.
"""

import re

from rust_scan import arguments, line, mask, production, production_files

CATALOGS = "assets/i18n"
I18N_CRATE = "crates/youtfast-i18n/src/"

# Words a widget may show untranslated: names and keyboard keys.
UNTRANSLATED_WORDS = frozenset({
    "YouTFast", "YouTube", "Ctrl", "Cmd", "Shift", "Alt", "Enter", "Esc", "Tab", "Space",
})

# The argument holding the message, by i18n function.
MESSAGE_ARGUMENTS = {"gettext": (1,), "format": (1,), "ngettext": (1, 2)}

# The argument holding the shown text, by widget method or constructor.
WIDGET_METHODS = {
    "label": 0, "button": 0, "small_button": 0, "heading": 0, "small": 0, "strong": 0,
    "weak": 0, "monospace": 0, "hyperlink_to": 0, "link": 0, "menu_button": 0, "collapsing": 0,
    "on_hover_text": 0, "on_disabled_hover_text": 0, "on_hover_text_at_pointer": 0,
    "hint_text": 0, "selected_text": 0, "alt_text": 0, "set_title": 0,
    "checkbox": 1, "radio": 1, "selectable_label": 1, "toggle_value": 1,
    "radio_value": 2, "selectable_value": 2,
}
WIDGET_CONSTRUCTORS = {
    "RichText::new": 0, "Button::new": 0, "Button::image_and_text": 1, "Label::new": 0,
    "Window::new": 0, "CollapsingHeader::new": 0, "ComboBox::from_label": 0,
    "Hyperlink::from_label_and_url": 0, "Checkbox::new": 1,
    "SelectableLabel::new": 1, "RadioButton::new": 1, "WidgetInfo::labeled": 2,
}

USE = re.compile(r"\buse\s+youtfast_i18n::(?:\{([^}]*)\}|(\*|\w+(?:\s+as\s+\w+)?))\s*;")
GLOB_SUPER = re.compile(r"\buse\s+super\s*::\s*\*\s*;")
QUALIFIED = re.compile(r"\byoutfast_i18n::(gettext|format|ngettext)\s*\(")
WIDGET = re.compile(
    r"\.\s*(" + "|".join(WIDGET_METHODS) + r")\s*\("
    r"|\b(" + "|".join(name.replace("::", r"\s*::\s*") for name in WIDGET_CONSTRUCTORS) + r")\s*\(")
LITERAL = re.compile(r'(?:r(#*)"(.*?)"\1|"((?:\\.|[^"\\])*)")', re.S)
STRING_WRAP = re.compile(r"(?:\b(?:std::string::)?String::from|\b(?:std::borrow::)?Cow::Borrowed)\s*\(\s*")
FORMAT_MACRO = re.compile(r"(?:\w+::)*format\s*!\s*\(\s*")
PLACEHOLDER = re.compile(r"\{\{|\}\}|\{[^{}]*\}")
PO_PLACEHOLDER = re.compile(r"\{[^{}]*\}")
URL = re.compile(r"\S+://\S+")
WORD = re.compile(r"[^\W\d_]{2,}")
ESCAPE = re.compile(r"\\(?:u\{([0-9a-fA-F_]+)\}|x([0-9a-fA-F]{2})|\n\s*|(.))", re.S)
SIMPLE_ESCAPES = {"n": "\n", "r": "\r", "t": "\t", "0": "\0", "\\": "\\", "'": "'", '"': '"'}
PO_ESCAPES = {"n": "\n", "t": "\t", "r": "\r", '"': '"', "\\": "\\"}


def rust_string(match):
    """The value of a Rust string literal matched by LITERAL."""
    if match[3] is None:
        return match[2]

    def unescape(escape):
        if escape[1] is not None:
            return chr(int(escape[1].replace("_", ""), 16))
        if escape[2] is not None:
            return chr(int(escape[2], 16))
        if escape[3] is None:
            return ""  # A line continuation drops the newline and the indentation.
        return SIMPLE_ESCAPES.get(escape[3], escape[0])

    return ESCAPE.sub(unescape, match[3])


def po_string(text):
    return re.sub(r'\\(.)', lambda m: PO_ESCAPES.get(m[1], m[0]), text)


def catalog(text):
    """Maps each msgid to {"line", "plural", "strings", "fuzzy", "duplicates"}; obsolete entries are left out."""
    entries = {}
    entry, key, fuzzy = None, None, False

    def finish():
        if entry is not None and entry.get("msgid"):
            msgid = entry["msgid"]
            duplicates = list(entries[msgid]["duplicates"]) + [entry["line"]] if msgid in entries else []
            entries[msgid] = {
                "line": entry["line"], "plural": entry.get("msgid_plural"),
                "strings": [value for name, value in entry.items() if name.startswith("msgstr")],
                "fuzzy": entry["fuzzy"], "duplicates": duplicates}

    for number, raw in enumerate(text.splitlines(), 1):
        stripped = raw.strip()
        if not stripped:
            finish()
            entry, key, fuzzy = None, None, False
            continue
        if stripped.startswith("#"):
            if stripped.startswith("#,") and "fuzzy" in stripped:
                finish()
                entry, key, fuzzy = None, None, True
            continue
        match = re.match(r'(msgid_plural|msgid|msgstr(?:\[\d+\])?)\s+"(.*)"$', stripped)
        if match:
            if match[1] == "msgid":
                finish()
                entry = {"line": number, "fuzzy": fuzzy}
                fuzzy = False
            if entry is None:
                continue
            key = match[1]
            entry[key] = po_string(match[2])
        elif entry is not None and key and re.fullmatch(r'"(.*)"', stripped):
            entry[key] += po_string(stripped[1:-1])
    finish()
    return entries


def joined_entries(text):
    """Yields the line of each entry that starts with no blank line after the one before it.

    The compiler reads the two as one entry, whose message matches neither.
    """
    after_string = False
    for number, raw in enumerate(text.splitlines(), 1):
        stripped = raw.strip()
        if after_string and re.match(r'msgid\s|#(?!~)', stripped):
            yield number
        after_string = bool(stripped) and not stripped.startswith("#")


def catalogs(root):
    return {path.stem: (path, catalog(path.read_text(encoding="utf-8")))
            for path in sorted((root / CATALOGS).glob("*.po"))}


def placeholders(text):
    return sorted(PO_PLACEHOLDER.findall(text.replace("{{", "").replace("}}", "")))


def problem(entry, plural, msgid=None):
    """Why an entry does not translate a message, or None."""
    if entry is None:
        return "missing"
    if entry["fuzzy"]:
        return "fuzzy"
    if plural is not None:
        if entry["plural"] != plural:
            return "plural differs"
        if len(entry["strings"]) < 2:
            return "missing plural form"
    if not entry["strings"] or not all(entry["strings"]):
        return "untranslated"
    if msgid is not None:
        if plural is None:
            if placeholders(entry["strings"][0]) != placeholders(msgid):
                return "placeholder mismatch"
        else:
            allowed = set(placeholders(msgid)) | set(placeholders(plural))
            if any(not set(placeholders(form)).issubset(allowed) for form in entry["strings"]):
                return "placeholder mismatch"
    return None


def parent_module(path, sources):
    """The file of the module a `src/…` file's `super` names, if it is in `sources`."""
    head, _, name = path.rpartition("/")
    if name in ("lib.rs", "main.rs") or "/" not in head:
        return None
    if name == "mod.rs":
        head, _, name = head.rpartition("/")
    candidates = ((f"{head}/lib.rs", f"{head}/main.rs") if head.endswith("/src")
                  else (f"{head}.rs", f"{head}/mod.rs"))
    return next((candidate for candidate in candidates if candidate in sources), None)


def argument_line(text, prod, span):
    """The line where an argument's expression starts, after the whitespace."""
    start, end = span
    argument = prod[start:end]
    return line(text, start + len(argument) - len(argument.lstrip()))


def i18n_functions(path, sources, cache):
    """Maps local names to the i18n function they call in this file.

    Names come from `use youtfast_i18n::…` and, through `use super::*;`,
    from the parent module.
    """
    if path in cache:
        return cache[path]
    cache[path] = names = {}
    code = mask(production(sources[path]))
    if GLOB_SUPER.search(code) and (parent := parent_module(path, sources)):
        names.update(i18n_functions(parent, sources, cache))
    if path.startswith(I18N_CRATE):
        names.update({name: name for name in MESSAGE_ARGUMENTS})
    for use in USE.finditer(code):
        if use[2] == "*":
            names.update({name: name for name in MESSAGE_ARGUMENTS})
            continue
        for item in (use[1] or use[2]).split(","):
            parts = item.split()
            if parts and parts[0] in MESSAGE_ARGUMENTS:
                names[parts[-1]] = parts[0]
    return names


def calls(names, code):
    """Yields (function, offset of `(`) for each i18n call; `names` maps local names."""
    seen = set()
    for match in QUALIFIED.finditer(code):
        seen.add(match.end() - 1)
        yield match[1], match.end() - 1
    if not names:
        return
    local = re.compile(r"(?<![\w.:])(" + "|".join(map(re.escape, names)) + r")\s*\(")
    for match in local.finditer(code):
        if match.end() - 1 not in seen:
            yield names[match[1]], match.end() - 1


def literal(text):
    """The value of `text` when it is one string literal, else None."""
    match = LITERAL.fullmatch(text.strip())
    return rust_string(match) if match else None


def shown_literal(text):
    """The literal a widget argument shows untranslated, if any."""
    text = text.strip().lstrip("&*").strip()
    if wrapped := STRING_WRAP.match(text):
        text = text[wrapped.end():].strip()
    macro = FORMAT_MACRO.match(text)
    if macro:
        match = LITERAL.match(text, macro.end())
        return PLACEHOLDER.sub(" ", rust_string(match)) if match else None
    match = LITERAL.match(text)
    if match and not text[match.end():].lstrip().startswith(("==", "!=", "+")):
        return rust_string(match)
    return None


def needs_translation(text):
    stripped = URL.sub(" ", text)
    return any(word not in UNTRANSLATED_WORDS for word in WORD.findall(stripped))


def source_messages(sources):
    """Yields (path, line, message, plural) for each literal i18n message in production code."""
    cache = {}
    for path, text, prod, code in production_files(sources):
        for function, opening in calls(i18n_functions(path, sources, cache), code):
            spans = arguments(code, opening)
            indexes = MESSAGE_ARGUMENTS[function]
            if len(spans) <= indexes[-1]:
                continue
            values = [literal(prod[slice(*spans[index])]) for index in indexes]
            if values[0] is None:
                continue
            plural = values[1] if len(values) > 1 else None
            yield path, argument_line(text, prod, spans[indexes[0]]), values[0], plural


def widget_literals(sources):
    """Yields (path, line, text) for each literal a production widget shows directly."""
    for path, text, prod, code in production_files(sources):
        if "/src/" not in path:
            continue
        for match in WIDGET.finditer(code):
            name = match[1] or re.sub(r"\s+", "", match[2])
            index = WIDGET_METHODS[name] if match[1] else WIDGET_CONSTRUCTORS[name]
            spans = arguments(code, match.end() - 1)
            if len(spans) <= index:
                continue
            shown = shown_literal(prod[slice(*spans[index])])
            if shown is not None and needs_translation(shown):
                yield path, argument_line(text, prod, spans[index]), shown


def check(root, sources):
    loaded = catalogs(root)
    if not loaded:
        yield f"{CATALOGS}:1: no .po catalogs; the interface would show only English"
        return
    for guide in sorted((root / "docs/i18n").glob("*/user-guide.md")):
        language = guide.parent.name
        if language not in loaded:
            yield f"{CATALOGS}:1: restore {language}.po for the documented interface language"
    for path, at, message, plural in source_messages(sources):
        if not needs_translation(message) and plural is None:
            continue  # Key names such as "Ctrl/Cmd+R" read the same in every language.
        missing = [f"{language} ({why})" for language, (_, entries) in loaded.items()
                   if (why := problem(entries.get(message), plural, message))]
        if missing:
            yield (f"{path}:{at}: {message!r} is not translated in {', '.join(missing)}; "
                   f"add a finished entry to each {CATALOGS}/<language>.po")
    union = {}
    for language, (po, entries) in loaded.items():
        relative = po.relative_to(root).as_posix()
        for at in joined_entries(po.read_text(encoding="utf-8")):
            yield (f"{relative}:{at}: this entry is joined to the one before it, so both show "
                   "in English; put a blank line between them")
        for message, entry in entries.items():
            for dup_line in entry.get("duplicates", ()):
                yield (f"{relative}:{dup_line}: duplicate msgid {message!r}; "
                       "keep one entry per message")
            union.setdefault(message, (language, entry))
    for language, (po, entries) in loaded.items():
        relative = po.relative_to(root).as_posix()
        for message, (source, other) in union.items():
            entry = entries.get(message)
            why = problem(entry, other["plural"], message)
            if why:
                at = entry["line"] if entry else 1
                yield (f"{relative}:{at}: {message!r} is {why} here but present in {source}.po; "
                       "translate it so the language does not fall back to English")
    for path, at, shown in widget_literals(sources):
        yield (f"{path}:{at}: the widget shows {shown.strip()!r} untranslated; "
               "pass it through youtfast_i18n (tr/trf) and add it to the catalogs")
