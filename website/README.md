# The website

The public site of KalkiDB: the homepage, the numbers and the guide. It is built with [Astro](https://astro.build) into plain files, which any host can serve. It needs Node.js 22.23 or later.

```bash
cd website
npm ci
npm run dev        # http://localhost:4321, and changes show at once
npm run build      # writes dist/
```

| Where | What |
| --- | --- |
| `src/styles/tokens.css` | the colours of [DESIGN.md](../DESIGN.md) under the same names, and the site's sizes |
| `src/styles/base.css` | type, links, buttons and the width of a page |
| `src/layouts/Page.astro` | what every page has: the head, the header and the footer |
| `src/site.ts` | the links in the header, and whether the repository and the downloads are public |
| `src/pages/index.astro` | the homepage. Its sections are in `src/home/`, and the one with numbers is `src/components/HomeNumbers.astro` |
| `src/pages/numbers.astro` | the page of numbers, whose parts `src/numbers/build.mjs` makes. Run it with `node` after a benchmark changes; with `--check` it fails when they are out of date |
| `content/guide/<slug>.md` | a page of the guide, with `title`, `description`, `group` and `order` on top. It becomes `/guide/<slug>` |
| `src/pages/guide/`, `src/guide/` | how the guide looks, its search, and what its Markdown can do |
| `tools/check_guide.py` | runs the guide's examples for the shell on a server: `python3 website/tools/check_guide.py target/release/kalkidb` |

- **Figures** come from [docs/benchmarks.json](../docs/benchmarks.json) and the logo from `docs/brand/`, never from a copy here.
- **Nothing loads from other sites:** fonts and scripts are part of the build.
- **`published` in `src/site.ts`** is off while the repository is private. Turn it on in the change that makes it public: the links to GitHub and the commands to install then appear.
- **`SITE_URL=https://… npm run build`** puts the public address into the pages, for search engines.
