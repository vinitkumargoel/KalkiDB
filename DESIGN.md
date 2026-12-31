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
| `page` | `#fafafa` | | `#0c0c0f` | | Page background |
| `card` | `#ffffff` | | `#131316` | | Sidebar, cards, tables, inputs, dialogs |
| `panel` | `#f4f4f5` | | `#1e1e23` | | What is selected or under the pointer, table headers, code |
| `line` | `#e4e4e7` | | `#2a2a30` | | Borders and dividers, decoration only |
| `edge` | `#cfcfd6` | | `#42424b` | | Borders of buttons and inputs |
| `ink` | `#18181b` | 17.0 | `#fafafa` | 18.7 | Text, main buttons |
| `muted` | `#5d5d68` | 6.2 | `#a1a1ac` | 7.6 | Labels, help text, icons |
| `accent` | `#cf1f35` | 5.2 | `#ff4d5e` | 6.0 | The icon of the page one is on, the selected tab, focus ring |

The names are light and dark in one, with `light-dark()`. Only the panel beside the sign-in form is steel, `#16191d`, in both themes.

### Status

| Name | Light | Contrast | Dark | Contrast | Icon |
| --- | --- | ---: | --- | ---: | --- |
| `ok` | `#15703f` | 5.9 | `#4cc38a` | 8.8 | Tick |
| `warn` | `#8a5700` | 5.8 | `#f0b849` | 10.8 | Triangle |
| `error` | `#b42318` | 6.3 | `#ff8a75` | 8.5 | Circle with a cross |
| `info` | `#1d5aa6` | 6.6 | `#6cb0f5` | 8.5 | Circle with an i |

**Our red is not an error.** The accent and `error` are both reds, so colour alone can't tell them apart:

- An error always has its icon and a sentence saying what went wrong, on a tinted panel.
- The accent never colours a sentence, a number, a banner or a status dot.
- A main button is `ink`, never red. Only a button that destroys data is red: outlined on the page, and filled in the dialog that confirms it.

## 4. Type

- **Exo 2, extra bold italic,** for the name in the logo and nothing else. It is already drawn as shapes in the logo files, so no font has to load.
- **Inter** for everything in the dashboard and on the website: titles, labels, tables and numbers. Weights 400, 500 and 600; page titles use 600. The bundled file has basic Latin letters, digits and a few signs, so other scripts show in the fallback: `system-ui, sans-serif`.
- Both are under the SIL Open Font License, so they can be bundled with the server.
- **The system's monospace** for documents, queries, ids and shell commands: `ui-monospace, Menlo, Consolas, monospace`.
- Sizes: 24 page title, 25 the number of a tile, 17 the title of a group of cards, 15 the title of a card, 14 all else, 13 labels, help text and code. Nothing smaller, except the key names in the search field.
- Line height 1.5 for text and 1.2 for titles. Numbers in tables and tiles use `font-variant-numeric: tabular-nums`.
- Sentence case everywhere: "New collection", not "New Collection".

## 5. Layout

- Spacing in steps of 4 px: 4, 8, 12, 16, 24, 32, 48.
- Sidebar 240 px, its pages in groups: Monitor, Database, Storage, Access, System. On a small screen it becomes a menu, and the page works down to 360 px.
- The bar on top says where one is, and has what works everywhere: search, light or dark, and how to connect.
- A page starts with its title, one line of help or numbers, and its buttons at the right. Tabs come under that.
- What belongs together is a card: `card` background, a `line` border, corners of 10 px. Buttons and inputs have corners of 7 px.
- Shadows are barely there, except under dialogs, the side panel and what else floats over the page. Don't put a card inside a card.

## 6. Components

- **Buttons:** 34 px high, 44 px on touch screens. One main (`ink`) button per view; the others are outlined.
- **Inputs:** `card` background, 1 px `edge` border, label above. Errors go under the field, in words.
- **Tables:** 40 px rows, numbers aligned right. A row that opens something says so when the pointer is on it. Long documents open in a side panel.
  On a phone each row becomes a small list with the names of its columns, except for documents, which scroll sideways.
- **Tiles:** a label, one number and one line about it. A small line under it shows how the number went.
- **Icons:** lines of 1.7 on a grid of 24, 16 px large, from the list in `pages.js`. They stand beside words, never in place of them; only the menu and light or dark have a name for screen readers alone.
- **Focus:** a 2 px `accent` ring, 2 px away from the control. Never remove it.
- **Empty states:** say what goes here and give the one action or command that fills it.
- **Destroying data:** the person types the name of the collection or database to confirm.
- **Motion:** 150 ms or less, and none under `prefers-reduced-motion`.

## 7. Charts

Series colours, in this order. Use no more than five; put the rest in "Other".

| Series | Light | Dark |
| --- | --- | --- |
| 1 | `#2456c9` | `#2f6ae0` |
| 2 | `#d6293e` | `#e0364c` |
| 3 | `#14a094` | `#22ab9b` |
| 4 | `#c8860f` | `#c98f1e` |
| 5 | `#b065e8` | `#b57ff0` |

People who see colours differently can tell any two of them apart, in both themes. Check that again when one changes.

- A measure keeps its colour on every screen: reads are series 1 and writes are series 2.
- The legend above a chart has the present value of each line; the page Metrics adds the mean and the highest. Always show the unit and the time range.
- Pointing at one chart marks the same moment in all of them.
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

- **Sizes** are larger and grow with the window: 40 to 76 px for the title of a page, 28 to 44 for a section, 17 for text and 14 for the smallest. They are in `website/src/styles/tokens.css`.
- **Sections are not cards.** Space and a `line` keep them apart. A card holds only what is a thing of its own, such as code or a picture.
- **Motion** may take up to a second and a half where it shows something: a number that grows, a line of code that changes. It runs once, never moves what is being read, and the result is there without it.
- **Kalki stands still.** The symbol is large on the homepage, whole and unanimated.
- **Links** in text are underlined, not red. Red marks the page and the tab one is on.

## 10. Words

Short, plain and exact. Say what happened and what to do: "Can't reach the server on port 27017. Check that it is running."
Show real numbers with units, and never "blazing fast" or "Oops".
