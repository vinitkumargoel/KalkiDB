# KalkiDB design

How KalkiDB looks: the logo, the colours, and the rules for the dashboard that ships with the server ([dashboard.md](docs/dashboard.md)) and for [the website](website/README.md).
Change this file in the same commit as the design it describes.

## 1. Feel

Plain, strong and exact: a console for work, at home beside those that people know from their cloud. A bar of steel stands over white and grey, edges are sharp, lines do the work of shadows, and one sharp red marks the thing that matters.
A screen with red in more than two or three places has too much of it.

## 2. Logo

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/brand/logo-dark.svg">
  <img src="docs/brand/logo-light.svg" alt="KalkiDB" height="120">
</picture>

Kalki, the tenth avatar of Vishnu, gallops over a database on his horse Devadatta with his sword forward. The cape, mane and tail are the red.

| File in `docs/brand/` | Use |
| --- | --- |
| `logo-light.svg`, `logo-dark.svg` | Symbol and name: README, sign-in page, website |
| `symbol-light.svg`, `symbol-dark.svg` (and `.png`) | Symbol alone, 48 px or larger |
| `icon.svg`, `icon-512.png`, `icon-32.png` | Horse's head on a steel tile: browser tab, app icon, anything under 48 px |

"Light" and "dark" name the background the file goes on.

- Leave clear space around the logo of at least one layer of the database stack.
- Don't recolour, stretch, tilt, outline or add a shadow to it, and don't put it on a photo or a red background.
- Kalki is a sacred figure. Don't use him in jokes, error pages or loading animations, and don't crop him.

## 3. Colours

Use the names, never the codes, in dashboard code. `Contrast` is against the page colour of that theme.

| Name | Light | Contrast | Dark | Contrast | Use |
| --- | --- | ---: | --- | ---: | --- |
| `page` | `#f4f5f7` | | `#0c0e11` | | Page background. `canvas` is the same |
| `band` | `#ffffff` | | `#111418` | | The sidebar, and the head of a page with its tabs |
| `card` | `#ffffff` | | `#15191e` | | Cards, tables, inputs |
| `thead` | `#f8f9fa` | | `#181c22` | | The heads of tables, the foot of a card |
| `float` | `#ffffff` | | `#1a1f25` | | Menus, dialogs, the side panel |
| `panel` | `#eff1f4` | | `#20252c` | | What is selected, tracks of bars, tags |
| `hover` | 4% of ink | | 5% of ink | | What is under the pointer, on whatever it lies |
| `line` | `#dfe2e7` | | `#272d35` | | Borders and dividers, decoration only |
| `edge` | `#c6cbd3` | | `#3d4550` | | Borders of buttons |
| `field` | `#868e9a` | 3.0 | `#67707e` | 3.9 | Borders of inputs, which nothing else tells from what is around them |
| `ink` | `#14181f` | 16.3 | `#f1f3f6` | 17.4 | Text, main buttons, with `on-ink` on them |
| `muted` | `#565e6a` | 6.0 | `#9ba4b1` | 7.7 | Labels, help text, icons |
| `accent` | `#d01f3a` | 5.2 | `#ff5166` | 6.1 | The icon of the page one is on, the line under the selected tab, focus |

The names are light and dark in one, with `light-dark()`. `steel`, `#101317`, is the same in both themes: the bar on top, the panel beside the sign-in form, and code with a title. What lies on it has `color-scheme: dark`, so that the names give their dark colours.
The greys lean a little to blue, as steel does.

### Status

| Name | Light | Contrast | Dark | Contrast | Icon |
| --- | --- | ---: | --- | ---: | --- |
| `ok` | `#0f7043` | 5.9 | `#45c98c` | 9.2 | Tick |
| `warn` | `#8a5300` | 6.1 | `#f2b544` | 10.6 | Triangle |
| `error` | `#b42318` | 6.4 | `#ff8a75` | 8.4 | Circle with a cross |
| `info` | `#1b5bb0` | 6.4 | `#6fb1ff` | 8.7 | Circle with an i |

**Our red is not an error.** The accent and `error` are both reds, so colour alone can't tell them apart:

- An error always has its icon and a sentence saying what went wrong, on a tinted panel.
- The accent never colours a sentence, a number, a banner or a status dot.
- A main button is `ink`, never red. Only a button that destroys data is red: outlined on the page, and filled in the dialog that confirms it.

## 4. Type

- **Exo 2, extra bold italic,** for the name in the logo and nothing else. It is already drawn as shapes in the logo files, so no font has to load.
- **Geist** for everything in the dashboard: titles, labels, tables and numbers. Weights 400, 500 and 600; page titles use 600. The bundled file has basic Latin letters, digits and a few signs, so other scripts show in the fallback: `system-ui, sans-serif`.
- **Geist Mono** for documents, queries, ids and shell commands, with `ui-monospace, Menlo, Consolas, monospace` behind it.
- Both are under the SIL Open Font License, so they can be bundled with the server. Together they are 21 KB.
- Sizes: 22 the number of a tile, 20 page title, 16 the title of a group of cards and of a dialog, 14 the title of a card and all else, 13 tables, labels, help text and code, 12 the heads of tables, the names of groups in the sidebar, badges, key names and tips. Nothing smaller.
- Line height 1.5 for text and 1.3 for titles. Numbers in tables and tiles use `font-variant-numeric: tabular-nums`.
- Sentence case everywhere: "New collection", not "New Collection".

## 5. Layout

- Spacing in steps of 4 px: 4, 8, 12, 16, 20, 24, 32, 48.
- **The bar on top is steel,** 52 px (`--bar`), and stays. At its left is the way to where one is: KalkiDB, the server with a menu of what one does with it, the page, and what is open in it. At its right are the search, how to connect, light or dark, and who is signed in.
- **The sidebar is under it,** 224 px, or 56 when it is folded (`Ctrl B`, and by itself in a window of up to 1080 px, as on a tablet); then it has icons only, and their names as tips. It has the pages in groups: Monitor, Database, Storage, Access, System. The page one is on has a red edge.
- **A page starts with its head,** `head()`, the first thing in `main`: its title, one line of help or numbers, and its buttons at the right. Tabs come right after it. Both lie on a white band over the whole width, and the cards under it on grey. Nothing stands between the head and its tabs.
- **What filters a whole page,** as a time range and a search, lies in `.m-band` right under the head, white as it is, and stays at `--bar` while the page moves.
- **On a phone,** up to 760 px, four pages and "Menu" stand at the bottom, in reach of the thumb. "Menu" brings all pages up in a sheet. Dialogs and the side panel come from the bottom too. Every page works down to 360 px.
- What sticks while the page moves stands at `top: var(--bar)`. The margin of a page is `--pad` (32, 24, 16 px), that of a card `--in` (16 px).
- What belongs together is a card: `card` background, a `line` border, corners of 8 px. Its title stands over a line with its buttons at the right; so does a `.toolbar` with what filters the table under it. Buttons and inputs have corners of 6 px.
- Nothing has a shadow except what floats over the page. Don't put a card inside a card.

## 6. Components

They are functions in `src/doors/web/ui.js` that return HTML, with their look in `app.css`. Use them before making another.

| What | Function | When |
| --- | --- | --- |
| Button | `btn(act, text, cls, arg)` | `main` once in a view, `danger`, `ghost`, `small`, `link`; a sign before the text: `sign("plus") + "New bucket"`. 32 px high, 44 on touch screens |
| Icon button | `signBtn(act, sign, name)` | Where many repeat, or everybody knows the icon. Its name shows as a tip |
| Menu | `menuBtn(items, { text })`, `openMenu(at, items)` | Three dots at the end of a row, more actions of a page, a right click |
| Popover | `openPop(button, html)` | A small form that needs no dialog, such as a filter |
| Tip | `data-tip="…"` on anything | The name of an icon. Never the only place of something one has to know |
| Dialog | `ask(title, body, yes, done)`, `sure(…)` | A question or a short form. `{ shape: "sheet" }` for a long form: it stands at the right edge |
| Side panel | `openSide(title, body, from, { cls, right })` | One thing out of a list, while the list stays |
| Card | `card(title, body, { help, right, foot })` | A part of a page |
| Table | `table(heads, rows)`, `sortHead(…)` | 40 px rows, 13 px text, numbers at the right. On a phone each row becomes a list with the names of its columns, except for documents, which scroll sideways |
| Tile | `tile(name, value, help, line)` in `.tiles` | A label, one number, one line about it. `.tiles.strip` puts them in one frame |
| Numbers that open charts | the page Overview | They stand in a list beside one chart, and above it where there is less room; the selected one has the red edge |
| Health | the page Overview | What needs someone comes first, a line each: what is wrong, what comes of it, and a button to where it is dealt with. What is fine or switched off is a strip of cells under it |
| Status | `state(kind, text)`, `badge(text, kind)`, `alert(html, kind)`, `checks(list)` | How something is, always with a sign; a word on a tint; a message about the page; a list of what is fine and what is not |
| Choice | `seg(…)`, `toggle(…)`, `choice(…)`, `setting(…)` | A few views; on or off; one of some cards; a row of settings |
| Parts of a whole | `split(parts)`, `meter(share)`, `bar(share)` | |
| Code with a title | `codeBox(title, text, html)` | A command or a file to copy, on steel. `copy(text)` is one line without a title |
| Not yet here | `soon()` | Grey fields in place of what the server has not answered yet |
| Nothing yet | `empty(sign, title, text, buttons)` | Says what goes here, and has the one action that fills it |

For screens that ask or show a lot, `parts.js` has more, with its look in `parts.css`:

| What | Function | When |
| --- | --- | --- |
| Dialog in steps | `guide(title, pages, yes, done)` | More than about six fields, or answers that decide what is asked next. The last step shows all of it once more. Each step is checked when one leaves it |
| Parts of a form | `formPart(title, help, body, { now })` | A long form: what it is about at the left, its fields at the right. With `now` it is folded, and that text says what is set in it |
| Not saved yet | `<form data-form="…" data-keep>` with `keepBar()` at its end | Settings on a page. It counts what has changed, and nobody loses that by going elsewhere |
| Two panes | `panes(key, a, b, { side, size, fold })` | A list or a tree beside what it opens. The browser keeps the width |
| Selected | `pickBar(n, word, actions, off)` | What one can do with the rows that are ticked |
| Filters | `chipRow(all, clear)` | What a list is filtered by, each with a cross |
| What changes | `textDiff(before, after)` | Before a document, a policy or settings are saved |
| One after another | `stepList(steps)` | A few numbered things to do, or that will happen |

- **Search** is one field, the kinds at the left (above the results in a window of up to 960 px), results in groups, and what the chosen one is at the right; on a phone, three dots at a result bring that up. Whatever a person can go to or start is in it: add
  a page to `ABOUT` and a command to `COMMANDS` in `search.js`.
- **Steps**, as in Connect, are numbered: a title, one line of help and at most one block of code, with its file or program above it. What is to be filled in is marked. What is filled into them stands beside them, and is folded into one line on a phone.
- **Icons:** lines of 1.7 on a grid of 24, 16 px large, from the list `SIGNS`.
- **Fields** have their label above, and errors under them, in words.
- **Focus:** a 2 px `accent` ring, 2 px away from the control; around a field an `ink` border with a soft ring, because a red field looks like an error. Never remove it.
- **Destroying data:** the person types the name of the collection or database to confirm.
- **Motion:** 200 ms or less, and none under `prefers-reduced-motion`. Things come from where they belong: a menu from its button, a sheet from its edge.

### Adding a page

A page has its own script and style sheet, named in `index.html` and `src/doors/dashboard/files.rs`. The script puts the page into `V`, what its buttons do into `ACT`, and what its forms do into `FORMS`:

```js
V.logs = {
  load: async () => { D.log = … },             // gets what it needs
  html: () => head("Logs", "…") + table(…),    // what it shows
  tick: n => [pollLog()], show: () => put("log", rows()), // once a second, and what is drawn anew after that
  crumbs: () => rest().map(p => p),            // more for the line on top: texts, or [text, address]
  cls: "wide",                                 // "wide": the whole width; "full": the whole window, and it scrolls by itself
  under: "metrics",                            // only for a page without an entry of its own in the sidebar
};
```

Its address is `#logs`, and `#logs/a/b` is the same page with `rest()` giving `["a", "b"]`; `hrefTo("logs", "a", "b")` makes such an address.
`node tools/dashboard_dev.mjs` shows changes without a build. Before a commit, run `tools/pack_web.py`; after a merge with conflicts in `packed`, too.

## 7. Charts

Series colours, in this order. Use no more than five; put the rest in "Other".

| Series | Light | Dark |
| --- | --- | --- |
| 1 | `#2f6fed` | `#4c8dff` |
| 2 | `#ea6a1a` | `#f0762b` |
| 3 | `#0f9d8a` | `#1fab96` |
| 4 | `#8b5cf6` | `#9b74f7` |
| 5 | `#d6469b` | `#dd55a4` |

People who see colours differently can tell neighbours apart, in both themes. Check that again when one changes. None of them is a red, so that a line never looks like an error or like the accent.

- A measure keeps its colour on every screen: reads are series 1 and writes are series 2.
- The legend above a chart has the present value of each line, or its mean when the time is over. Large charts add a table with the lowest and the highest, and when they were. Always show the unit and the time range.
- Failures are drawn in `error`, as the only measure with a colour of the status list.
- Lines have a wash of their colour that fades to the bottom. Parts of a whole are stacked. Where a point stands for several, a pale band goes from their lowest to their highest.
- What is compared to is dotted, in the colour of its measure, and the legend names it.
- The axis of time has round moments, and always all of the range that was chosen, also where nothing is known.
- Pointing at one chart marks the same moment in all of them. The arrow keys do the same, and a screen reader hears the values.
- One axis for a chart. Two measures of different kinds are two charts.
- Start bars and filled areas at zero. Show missing data as a gap, not as zero.

## 8. The dashboard must stay light

KalkiDB is chosen for its small footprint, and its dashboard has to match.

- Served by the database itself, with every font, script and image bundled: no requests to other sites, so it works offline.
- Plain numbers refresh at most once a second, and a hidden tab stops refreshing.
- The logo and icon in `src/doors/web/` are the ones of `docs/brand/` with coordinates rounded, which makes them a third of the size.
- Both themes from the start, following the system's setting until the person chooses one.

## 9. The website

The public site in `website/` has the same logo, colours, fonts and words. A page is read there, not operated, so these differ:

- **A page is a stack of layers,** like the database under Kalki: bands over the full width, each on its own ground. The opening lies on `steel` and its lower edge is round, as the lid of the drum is. The bands after it change between `page` and `canvas`, with at most one more on `steel`. The last is the call to try it, on red, over a footer on `steel` with the logo's light cut between them.
- **Red as a ground** is for that last band alone, `#c91d37` with white on it. No logo stands on it.
- **`steel`** is `#101317`, and `#161a1f` on the dark theme's page. What lies on it takes the colours of the dark theme.
- **Titles** are in **Archivo**, wide (112%) and 700 to 750, which has the weight of the figure in the logo. Everything else stays in Geist. The page is plain white, `#ffffff`, in the light theme.
- **Sizes** are larger and grow with the window: 38 to 72 px for the title of a page, 28 to 46 for a section, 17 for text and 14 for the smallest. They are in `website/src/styles/tokens.css`.
- **Code** is on `steel` in both themes. The line that matters is marked and the others step back.
- **Sections are not cards.** Their ground and space keep them apart. A card holds only what is a thing of its own, such as code or a picture.
- **Motion** may take up to a second and a half where it shows something: a number that grows, a line of code that changes. It runs once, never moves what is being read, and the result is there without it.
- **Kalki stands still.** The symbol is large on the homepage, whole and unanimated.
- **Links** in text are underlined, not red. Red marks the page and the tab one is on.

## 10. Words

Short, plain and exact. Say what happened and what to do: "Can't reach the server on port 27017. Check that it is running."
Show real numbers with units, and never "blazing fast" or "Oops".
