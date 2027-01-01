# Gale website

Edit [the lessons](../handbook.md), [module reference](../std.md) or the layout, CSS and JavaScript in this directory. From the repository root:

```sh
python3 docs/build-handbook.py
python3 tests/test_handbook.py
```

Commit the generated `docs/handbook.html` alongside your edits. Open it directly for an offline preview. With Gale built, run `GLC=target/release/glc python3 tests/test_handbook.py` to check the lessons, guides, library examples and multi-package word counter.

To also install the React guide dependencies and build its JSX with Vite in a temporary project, run `TEST_REACT=1 GLC=target/release/glc python3 tests/test_handbook.py Handbook.test_guides` with Node.js and npm. The default tests do not fetch npm packages.

To preview the current documentation, open `http://127.0.0.1:8000/docs/` after running:

```sh
tools/prepare-website.sh
python3 -m http.server 8000 --bind 127.0.0.1 --directory target/site
```

`tools/prepare-website.sh` verifies the installer against its pinned digest. Update the installer tag and digest together. `/docs/` renders the current lessons with module pages from `docs/std.md`. Pages adds the matching API at `/docs/std/`. `brand/web/` supplies the fonts, logos and palette.

The release tag sets the displayed version, the manual command, the agent prompt and `/llms.txt` (generated from [the template](llms.txt)). The prompt uses the public URL so it can be pasted into an agent outside the local preview. Offline builds use the CLI manifest version. Distribution builds can provide their own installer command.

The handbook uses `#` for navigation groups, `##` for pages and `###` for sections in the page outline. Getting Started precedes the first group. Each `## std/io` in `docs/std.md` supplies usage examples for one module. Matching tutorials in `docs/handbook.md` appear first. The library index comes from `docs/reference/catalog.json`. Never copy API tables into Markdown: [regenerate the compiler projection](../reference/README.md) after changing public declarations or their comments.

The Pages workflow builds on site changes and release events. Enable GitHub Actions under Settings → Pages and set the repository variable `GALE_PAGES_ENABLED` to `true` to enable deployment. Pull requests build without deploying.
