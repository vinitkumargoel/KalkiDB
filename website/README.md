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
| `src/pages/index.astro` | the homepage. `src/components/HomeNumbers.astro` is the part of it with numbers |
| `src/pages/numbers.astro` | the page of numbers |
| `content/guide/<slug>.md` | a page of the guide, with `title`, `description`, `group` and `order` on top. It becomes `/guide/<slug>` |
| `src/pages/guide/` | how the guide looks |

- **Figures** come from [docs/benchmarks.json](../docs/benchmarks.json) and the logo from `docs/brand/`, never from a copy here.
- **Nothing loads from other sites:** fonts and scripts are part of the build.
- **`published` in `src/site.ts`** is off while the repository is private. Turn it on in the change that makes it public: the links to GitHub and the commands to install then appear.
- **`SITE_URL=https://… npm run build`** puts the public address into the pages, for search engines.
