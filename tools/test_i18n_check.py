import tempfile
import unittest
from pathlib import Path

import i18n_check

UI = "crates/youtfast-ui/src/lib.rs"
CHILD = "crates/youtfast-ui/src/child.rs"
HEADER = 'msgid ""\nmsgstr ""\n"Language: xx\\n"\n\n'


def po(*entries):
    return HEADER + "\n".join(entries)


def message(source, translation="Übersetzt"):
    return f'msgid "{source}"\nmsgstr "{translation}"\n'


def plural(source, plural_source, forms=("eins", "viele")):
    lines = [f'msgid "{source}"', f'msgid_plural "{plural_source}"']
    lines += [f'msgstr[{index}] "{form}"' for index, form in enumerate(forms)]
    return "\n".join(lines) + "\n"


IMPORT = "use youtfast_i18n::{Locale, format as trf, gettext as tr, ngettext};\n"


class I18nCheckTests(unittest.TestCase):
    def setUp(self):
        self.directory = tempfile.TemporaryDirectory()
        self.root = Path(self.directory.name)
        (self.root / i18n_check.CATALOGS).mkdir(parents=True)
        self.addCleanup(self.directory.cleanup)

    def catalogs(self, **catalogs):
        for language, text in catalogs.items():
            (self.root / i18n_check.CATALOGS / f"{language.replace('_', '-')}.po").write_text(text)

    def check(self, sources):
        return list(i18n_check.check(self.root, sources))

    def test_translated_messages_under_any_alias_pass(self):
        entries = (message("Retry"), message("Loading {what}…", "Lade {what}…"),
                   plural("{count} view", "{count} views", ("{count} Aufruf", "{count} Aufrufe")))
        self.catalogs(de=po(*entries), pt_BR=po(*entries))
        code = IMPORT + (
            'fn f(locale: Locale) {\n'
            '    ui.button(tr(locale, "Retry"));\n'
            '    ui.label(trf(\n        locale,\n        "Loading {what}…",\n        &[],\n    ));\n'
            '    ngettext(locale, "{count} view", "{count} views", 2);\n'
            '}\n')
        self.assertEqual(self.check({UI: code}), [])

    def test_a_message_missing_empty_or_fuzzy_names_each_language(self):
        self.catalogs(de=po(message("Retry", "")), es=po('#, fuzzy\n' + message("Retry", "Reintentar")),
                      fr=po(message("Other")), it=po(message("Retry", "Riprova"), message("Other")))
        errors = self.check({UI: IMPORT + 'fn f() { tr(locale, "Retry"); }\n'})
        self.assertIn(f"{UI}:2: 'Retry' is not translated in de (untranslated), es (fuzzy), "
                      "fr (missing); add a finished entry", errors[0])

    def test_qualified_calls_escapes_and_line_continuations_are_read(self):
        self.catalogs(de=po(message('Say \\"hi\\"\\n'), message("One line")))
        code = ('fn f() {\n    youtfast_i18n::gettext(locale, "Say \\"hi\\"\\n");\n'
                '    youtfast_i18n::gettext(locale, "One \\\n        line");\n'
                '    youtfast_i18n::gettext(locale, "Absent");\n}\n')
        errors = self.check({UI: code})
        self.assertEqual(len(errors), 1, errors)
        self.assertTrue(errors[0].startswith(f"{UI}:5: 'Absent'"), errors)

    def test_a_plural_must_match_the_catalog(self):
        self.catalogs(de=po(plural("{count} reply", "{count} answers")))
        errors = self.check({UI: IMPORT + 'fn f() { ngettext(locale, "{count} reply", "{count} replies", n); }\n'})
        self.assertEqual(len(errors), 1)
        self.assertIn("de (plural differs)", errors[0])

    def test_tests_comments_and_unrelated_functions_are_ignored(self):
        self.catalogs(de=po(message("Known")))
        code = IMPORT + (
            '// tr(locale, "In a comment");\n'
            'fn f() { let x = format!("{}", 1); std::fmt::format(args); self.tr(locale, "Method"); }\n'
            '#[cfg(test)]\nmod tests {\n    fn t() { tr(locale, "Only in a test"); }\n}\n'
            '#[test]\nfn single() { ui.label("Test text"); }\n')
        self.assertEqual(self.check({UI: code}), [])

    def test_aliases_come_through_use_super_glob(self):
        self.catalogs(de=po(message("Known")))
        sources = {UI: IMPORT + "mod child;\n", CHILD: 'use super::*;\nfn f() { tr(locale, "Unknown"); }\n'}
        errors = self.check(sources)
        self.assertEqual(len(errors), 1, errors)
        self.assertTrue(errors[0].startswith(f"{CHILD}:2: 'Unknown'"), errors)

    def test_key_names_need_no_catalog_entry(self):
        self.catalogs(de=po(message("Known")))
        self.assertEqual(self.check({UI: IMPORT + 'fn f() { tr(locale, "Ctrl/Cmd+R"); tr(locale, "Alt+←"); }\n'}), [])

    def test_every_catalog_translates_what_any_catalog_has(self):
        self.catalogs(de=po(message("Shared"), message("Only here")), es=po(message("Shared"), message("Only here", "")),
                      fr=po(message("Shared")))
        errors = self.check({})
        self.assertEqual(len(errors), 2, errors)
        self.assertIn("assets/i18n/es.po:8: 'Only here' is untranslated here but present in de.po; "
                      "translate it so the language does not fall back to English", errors)
        self.assertTrue(any(error.startswith("assets/i18n/fr.po:1: 'Only here' is missing") for error in errors))

    def test_entries_without_a_blank_line_between_them_are_reported(self):
        apart = po(message("One"), message("Two"), "#. a comment\n" + message("Three"))
        joined = po(message("One") + message("Two"), message("Three"))
        commented = po(message("One") + "#. a comment\n" + message("Two"), message("Three"))
        self.catalogs(de=apart, es=joined, fr=commented)
        errors = self.check({UI: ""})
        self.assertEqual([error.split(": ")[0] for error in errors],
                         ["assets/i18n/es.po:7", "assets/i18n/fr.po:7"])
        self.assertIn("put a blank line between them", errors[0])

    def test_multiline_catalog_strings_and_obsolete_entries(self):
        self.catalogs(de=po('msgid ""\n"Long "\n"message"\nmsgstr ""\n"Lange "\n"Nachricht"\n',
                            '#~ msgid "Old"\n#~ msgstr "Alt"\n'),
                      es=po(message("Long message")))
        self.assertEqual(self.check({UI: IMPORT + 'fn f() { tr(locale, "Long message"); }\n'}), [])
        self.assertEqual(i18n_check.catalog(po('#~ msgid "Old"\n#~ msgstr "Alt"\n')), {})

    def test_missing_translations_are_reported_for_every_affected_language(self):
        self.catalogs(de=po(message("Close tab")), es=po(), fr=po())
        errors = self.check({UI: IMPORT + 'fn f() { tr(locale, "Close tab"); }\n'})
        self.assertTrue(any("es (missing), fr (missing)" in error for error in errors), errors)

    def test_widgets_showing_literals_are_reported(self):
        self.catalogs(de=po(message("Known")))
        code = IMPORT + (
            'fn f() {\n'
            '    ui.label("Hello");\n'
            '    ui.label(format!("{} views", n));\n'
            '    ui.checkbox(&mut on, "Follow video");\n'
            '    egui::RichText::new(\n        "Spread"\n    );\n'
            '    response.on_hover_text(&"Tip");\n'
            '    egui::WidgetInfo::labeled(egui::WidgetType::Button, true, "Open");\n'
            '}\n')
        errors = self.check({UI: code})
        reported = [error.split(": the widget shows ")[1].split(" untranslated")[0] for error in errors]
        self.assertEqual(reported, ["'Hello'", "'views'", "'Follow video'", "'Spread'", "'Tip'", "'Open'"])
        self.assertTrue(errors[3].startswith(f"{UI}:7:"), errors)

    def test_translated_or_language_neutral_widget_text_passes(self):
        self.catalogs(de=po(message("Hello")))
        code = IMPORT + (
            'fn f() {\n'
            '    ui.label(tr(locale, "Hello"));\n'
            '    ui.label(format!("{} · {count}", a));\n'
            '    ui.label(format!("{} (Ctrl/Cmd+Enter)", tr(locale, "Hello")));\n'
            '    ui.label("·");\n'
            '    ui.label("4K");\n'
            '    ui.hyperlink_to(tr(locale, "Hello"), "https://example.org/install");\n'
            '    window.set_title("YouTFast");\n'
            '    ui.label(title);\n'
            '    ui.checkbox(&mut "on", tr(locale, "Hello"));\n'
            '    if node.label() == Some("Close tab") {}\n'
            '}\n')
        self.assertEqual(self.check({UI: code}), [])

    def test_widget_literals_outside_src_are_not_interface_text(self):
        self.catalogs(de=po(message("Known")))
        sources = {"crates/youtfast-ui/tests/frame.rs": 'fn helper() { ui.label("Fixture"); }\n',
                   "crates/youtfast-i18n/build.rs": 'fn main() { ui.label("Build"); }\n'}
        self.assertEqual(self.check(sources), [])

    def test_no_catalogs_is_reported(self):
        self.assertEqual(len(list(i18n_check.check(self.root, {}))), 1)

    def test_obsolete_fuzzy_does_not_bleed_and_duplicates_plurals_and_placeholders_are_checked(self):
        self.catalogs(
            de=po('#, fuzzy\n#~ msgid "Gone"\n#~ msgstr "Weg"\n',
                  message("Live", "Aktiv"),
                  message("Loading {what}…", "Lade {quem}…"),
                  message("Dup", "A"),
                  message("Dup", "B"),
                  'msgid "{count} item"\nmsgid_plural "{count} items"\nmsgstr[0] "{count} Eintrag"\n'),
            es=po(message("Live", "Activo"),
                  message("Loading {what}…", "Cargando {what}…"),
                  message("Dup", "A"),
                  plural("{count} item", "{count} items", ("{count} elemento", "{count} elementos"))),
        )
        errors = self.check({UI: IMPORT + 'fn f() { tr(locale, "Live"); }\n'})
        self.assertFalse(any("'Live'" in e for e in errors), errors)
        self.assertTrue(any("duplicate msgid 'Dup'" in e for e in errors), errors)
        self.assertTrue(any("placeholder mismatch" in e and "'Loading {what}…'" in e for e in errors), errors)
        self.assertTrue(any("missing plural form" in e and "'{count} item'" in e for e in errors), errors)

    def test_glob_import_new_widgets_string_from_and_sentences_with_urls_are_checked(self):
        self.catalogs(de=po(message("Known")))
        code = (
            'use youtfast_i18n::*;\n'
            'fn f() {\n'
            '    gettext(locale, "Missing");\n'
            '    ui.link("Read docs");\n'
            '    ui.toggle_value(&mut on, "Autoplay");\n'
            '    egui::Hyperlink::from_label_and_url("Install guide", "https://example.org");\n'
            '    egui::Button::image_and_text(img, String::from("Download"));\n'
            '    ui.label("Open https://example.org in browser");\n'
            '    ui.label("https://example.org/docs");\n'
            '}\n'
        )
        errors = self.check({UI: code})
        self.assertTrue(any("'Missing' is not translated" in e for e in errors), errors)
        shown = [e.split(": the widget shows ")[1].split(" untranslated")[0]
                 for e in errors if ": the widget shows " in e]
        self.assertEqual(shown, ["'Read docs'", "'Autoplay'", "'Install guide'",
                                 "'Download'", "'Open https://example.org in browser'"])


if __name__ == "__main__":
    unittest.main()
