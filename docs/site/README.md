# Gale website

Edit [the lessons](../handbook.md), [module reference](../std.md) or the layout, CSS and JavaScript in this directory. From the repository root:

```sh
python3 docs/build-handbook.py
python3 tests/test_handbook.py
```

Commit the generated `docs/handbook.html` alongside your edits. Open it directly for an offline preview. With Gale built, run `GLC=target/release/glc python3 tests/test_handbook.py` to check the examples and the multi-package word counter.

To preview the current handbook, open `http://127.0.0.1:8000/handbook/` after running:

```sh
tools/prepare-website.sh
python3 -m http.server 8000 --bind 127.0.0.1 --directory target/site
```

`tools/prepare-website.sh` verifies the installer and release Markdown against their pinned digests. Update the tag and both digests together. `/docs/` renders the release lessons; `/handbook/` previews the current lessons and incorporates module pages from `docs/std.md`. The original release download is unchanged. `brand/web/` supplies the fonts, logos and palette.

The release tag sets the displayed version, the manual command, the agent prompt and `/llms.txt` (generated from [the template](llms.txt)). The prompt uses the public URL so it can be pasted into an agent outside the local preview. Offline builds use the CLI manifest version. Distribution builds can provide their own installer command.

The handbook uses `#` for navigation groups, `##` for pages and `###` for sections in the page outline. Getting Started precedes the first group. In Standard Libraries, pages with matching titles receive the module reference after their tutorial. Other modules get their own page automatically.

The Pages workflow builds on site changes and release events. Enable GitHub Actions under Settings → Pages and set the repository variable `GALE_PAGES_ENABLED` to `true` to enable deployment. Pull requests build without deploying.
