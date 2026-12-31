// The colours of code: ours, on steel, in both themes. Quiet, so that a marked line is what is seen first.
import type { ThemeRegistration } from "shiki";

const rule = (foreground: string, ...scope: string[]) => ({ scope, settings: { foreground } });
export default {
  name: "kalkidb",
  type: "dark",
  fg: "#e6e9ee",
  bg: "#14181d",
  settings: [
    { settings: { foreground: "#e6e9ee", background: "#14181d" } },
    rule("#929cab", "comment", "punctuation.definition.comment"),
    rule("#a5dcb9", "string", "punctuation.definition.string", "string.unquoted"),
    rule("#ff8f9d", "keyword", "storage", "keyword.operator.new", "constant.language"),
    rule("#e6e9ee", "keyword.operator", "storage.type.function.arrow"),
    rule("#93c1ff", "entity.name.function", "support.function", "entity.name.command", "support.class", "entity.name.type"),
    rule("#f5c778", "constant.numeric", "constant.other.option", "variable.parameter.option"),
    rule("#c5ccd6", "punctuation", "meta.brace"),
  ],
} satisfies ThemeRegistration;
