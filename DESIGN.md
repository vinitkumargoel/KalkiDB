# KalkiDB design

How KalkiDB looks: the logo, the colours, and the rules for the dashboard that ships with the server ([dashboard.md](docs/dashboard.md)) and for [the website](website/README.md).
Change this file in the same commit as the design it describes.

## 1. Feel

Plain, strong and fast, and at home beside the consoles that people know from their cloud. Grey does the work and one sharp red marks the thing that matters.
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
| `canvas` | `#f3f4f6` | | `#08090b` | | What the page lies on: the sidebar, and the margin around the page |
| `page` | `#fbfbfc` | | `#0c0e11` | | Page background |
| `card` | `#ffffff` | | `#161a1f` | | Cards, tables, inputs |
| `float` | `#ffffff` | | `#1c2127` | | Menus, dialogs, the side panel |
| `panel` | `#f2f3f5` | | `#20252b` | | What is selected, tracks of bars, tags |
| `hover` | 4% of ink | | 5% of ink | | What is under the pointer, on whatever it lies |
| `line` | `#e5e7eb` | | `#272d35` | | Borders and dividers, decoration only |
| `edge` | `#d0d4db` | | `#3d4550` | | Borders of buttons |
| `field` | `#8d95a1` | 2.9 | `#67707e` | 3.9 | Borders of inputs, which nothing else tells from what is around them |
| `ink` | `#12151a` | 17.7 | `#f1f3f6` | 17.4 | Text, main buttons |
| `muted` | `#59616d` | 6.1 | `#9ba4b1` | 7.7 | Labels, help text, icons |
| `accent` | `#d01f3a` | 5.2 | `#ff5166` | 6.1 | The icon of the page one is on, the line under the selected tab, focus |

The names are light and dark in one, with `light-dark()`. Only the panel beside the sign-in form is `steel`, `#101317`, in both themes.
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
- Sizes: 24 the number of a tile, 22 page title, 16 the title of a group of cards and of a dialog, 15 the title of a card, 14 all else, 13 labels, help text and code, 12 the names of groups in the sidebar, badges, key names and tips. Nothing smaller.
- Line height 1.5 for text and 1.3 for titles. Numbers in tables and tiles use `font-variant-numeric: tabular-nums`.
- Sentence case everywhere: "New collection", not "New Collection".

## 5. Layout

- Spacing in steps of 4 px: 4, 8, 12, 16, 20, 24, 32, 48.
- **The sidebar lies on the canvas, and the page is a sheet beside it,** with corners of 14 px. The sidebar is 248 px, or 60 when it is folded (`Ctrl B`, and by itself in a window of up to 1080 px); then it has icons only, and their names as tips. On top is the server with a menu of what one does with it, then the search, then the pages in groups: Monitor, Database, Storage, Access, System. At the bottom is who is signed in, with the theme and the way out.
- **On a phone,** up to 860 px, four pages and "Menu" stand at the bottom, in reach of the thumb. "Menu" brings all pages up in a sheet. Dialogs and the side panel come from the bottom too. Every page works down to 360 px.
- The bar on top says where one is, and has light or dark and how to connect.
- A page starts with its title, one line of help or numbers, and its buttons at the right. Tabs come under that.
- What belongs together is a card: `card` background, a `line` border, corners of 12 px. Buttons and inputs have corners of 8 px.
- Shadows are barely there, except under what floats over the page. Don't put a card inside a card.

## 6. Components

They are functions in `src/doors/web/ui.js` that return HTML, with their look in `app.css`. Use them before making another.

| What | Function | When |
| --- | --- | --- |
| Button | `btn(act, text, cls, arg)` | `main` once in a view, `danger`, `ghost`, `small`, `link`; a sign before the text: `sign("plus") + "New bucket"`. 34 px high, 44 on touch screens |
| Icon button | `signBtn(act, sign, name)` | Where many repeat, or everybody knows the icon. Its name shows as a tip |
| Menu | `menuBtn(items, { text })`, `openMenu(at, items)` | Three dots at the end of a row, more actions of a page, a right click |
| Popover | `openPop(button, html)` | A small form that needs no dialog, such as a filter |
| Tip | `data-tip="…"` on anything | The name of an icon. Never the only place of something one has to know |
| Dialog | `ask(title, body, yes, done)`, `sure(…)` | A question or a short form. `{ shape: "sheet" }` for a long form: it stands at the right edge |
| Side panel | `openSide(title, body, from, { cls, right })` | One thing out of a list, while the list stays |
| Card | `card(title, body, { help, right, foot })` | A part of a page |
| Table | `table(heads, rows)`, `sortHead(…)` | 42 px rows, numbers at the right. On a phone each row becomes a list with the names of its columns, except for documents, which scroll sideways |
| Tile | `tile(name, value, help, line)` in `.tiles` | A label, one number, one line about it. `.tiles.strip` puts them in one frame |
| Numbers that open charts | the page Overview | The tiles stand in one strip, and the selected one opens its chart under them |
| Health | the page Overview | One line for each thing that can go wrong, and where it leads. Problems come first. What is only switched off is grey, not a warning |
| Status | `state(kind, text)`, `badge(text, kind)`, `alert(html, kind)`, `checks(list)` | How something is, always with a sign; a word on a tint; a message about the page; a list of what is fine and what is not |
| Choice | `seg(…)`, `toggle(…)`, `choice(…)`, `setting(…)` | A few views; on or off; one of some cards; a row of settings |
| Parts of a whole | `split(parts)`, `meter(share)`, `bar(share)` | |
| Nothing yet | `empty(sign, title, text, buttons)` | Says what goes here, and has the one action that fills it |

- **Search** is one field, the kinds under it, results in groups at the left and what the chosen one is at the right. Whatever a person can go to or start is in it: add
  a page to `ABOUT` and a command to `COMMANDS` in `search.js`.
- **Steps**, as in Connect, are numbered: a title, one line of help and at most one block of code, with its file or program above it. What is to be filled in is marked.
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
