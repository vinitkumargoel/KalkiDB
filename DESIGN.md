# SandpiperDB design

How SandpiperDB looks: the logo, the colours, and the rules for the dashboard that ships with the server ([dashboard.md](docs/dashboard.md)).
Change this file in the same commit as the design it describes.

## 1. Feel

Plain, strong and fast. Steel does the work and one sharp red marks the thing that matters.
A screen with red in more than two or three places has too much of it.

## 2. Logo

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/brand/logo-dark.svg">
  <img src="docs/brand/logo-light.svg" alt="SandpiperDB" height="120">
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
| `page` | `#ffffff` | | `#16191d` | | Page background |
| `panel` | `#f4f5f6` | | `#20252b` | | Cards, table headers, inputs |
| `line` | `#d9dde1` | | `#343b43` | | Borders and dividers, decoration only |
| `ink` | `#16191d` | 17.6 | `#f2f3f5` | 15.9 | Text, main buttons |
| `muted` | `#59616b` | 6.3 | `#a3abb5` | 7.6 | Labels, help text, input borders |
| `accent` | `#cf1f35` | 5.4 | `#ff4d5e` | 5.4 | Selected item, focus ring, the key line of a chart |

The sidebar is steel `#16191d` in both themes, with white text and `#ff4d5e` for the selected item.

### Status

| Name | Light | Contrast | Dark | Contrast | Icon |
| --- | --- | ---: | --- | ---: | --- |
| `ok` | `#1a7f4b` | 5.0 | `#4cc38a` | 8.0 | Tick |
| `warn` | `#9a6200` | 5.1 | `#f0b849` | 9.8 | Triangle |
| `error` | `#b42318` | 6.6 | `#ff8a75` | 7.7 | Circle with a cross |
| `info` | `#2563a8` | 6.1 | `#6cb0f5` | 7.7 | Circle with an i |

**Our red is not an error.** The accent and `error` are both reds, so colour alone can't tell them apart:

- An error always has its icon and a sentence saying what went wrong, on a tinted panel.
- The accent never colours a sentence, a number, a banner or a status dot.
- A main button is `ink`, never red. Only a button that destroys data is red: outlined on the page, and filled in the dialog that confirms it.

## 4. Type

- **Exo 2, extra bold italic,** for the name in the logo and nothing else. It is already drawn as shapes in the logo files, so no font has to load.
- **Inter** for everything in the dashboard and on the website: titles, labels, tables and numbers. Weights 400, 500 and 600; page titles use 600. The bundled file has basic Latin letters, digits and a few signs, so other scripts show in the fallback: `system-ui, sans-serif`.
- Both are under the SIL Open Font License, so they can be bundled with the server.
- **The system's monospace** for documents, queries, ids and shell commands: `ui-monospace, Menlo, Consolas, monospace`.
- Sizes: 28 page title, 20 section title, 16 body, 14 tables and labels. Nothing smaller than 13.
- Line height 1.5 for text and 1.2 for titles. Numbers in tables and tiles use `font-variant-numeric: tabular-nums`.
- Sentence case everywhere: "New collection", not "New Collection".

## 5. Layout

- Spacing in steps of 4 px: 4, 8, 12, 16, 24, 32, 48.
- Sidebar 220 px. Under 800 px wide it becomes a menu, and the page works down to 360 px.
- Corners 4 px. No shadows, except on menus and dialogs that float over the page.
- Lines and space separate things. Don't put a card inside a card.

## 6. Components

- **Buttons:** 36 px high, 44 px on touch screens. One main (`ink`) button per view; the others are outlined.
- **Inputs:** `panel` background, 1 px `muted` border, label above. Errors go under the field, in words.
- **Tables:** 36 px rows, numbers aligned right, headers that stay in view. Long documents open in a side panel.
- **Focus:** a 2 px `accent` ring, 2 px away from the control. Never remove it.
- **Empty states:** say what goes here and give the one action or command that fills it.
- **Destroying data:** the person types the name of the collection or database to confirm.
- **Motion:** 150 ms or less, and none under `prefers-reduced-motion`.

## 7. Charts

Series colours, in this order. Use no more than five; put the rest in "Other".

| Series | Light | Dark |
| --- | --- | --- |
| 1 | `#16191d` | `#f2f3f5` |
| 2 | `#cf1f35` | `#ff4d5e` |
| 3 | `#2f7f86` | `#56b3bb` |
| 4 | `#a86a00` | `#e0a63a` |
| 5 | `#6b7480` | `#8d97a3` |

- A measure keeps its colour on every screen: reads are series 1 and writes are series 2.
- Label lines directly when there is room. Always show the unit and the time range.
- Start bars and filled areas at zero. Show missing data as a gap, not as zero.

## 8. The dashboard must stay light

SandpiperDB is chosen for its small footprint, and its dashboard has to match.

- Served by the database itself, with every font, script and image bundled: no requests to other sites, so it works offline.
- Plain numbers refresh at most once a second, and a hidden tab stops refreshing.
- The logo and icon in `src/web/` are the ones of `docs/brand/` with coordinates rounded, which makes them a third of the size.
- Both themes from the start, following the system's setting.

## 9. Words

Short, plain and exact. Say what happened and what to do: "Can't reach the server on port 27017. Check that it is running."
Show real numbers with units, and never "blazing fast" or "Oops".
