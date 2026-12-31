# Gale website

Edit [the lessons](../handbook.md) or the layout, CSS and JavaScript in this directory. From the repository root:

```sh
python3 docs/build-handbook.py
python3 tests/test_handbook.py
```

Commit the generated `docs/handbook.html` alongside your edits. Open it directly for an offline preview. With Gale built, run `GLC=target/release/glc python3 tests/test_handbook.py` to check the examples and the multi-package word counter.

To preview the hosted version, substitute your repository name and open `http://localhost:8000/`:

```sh
python3 docs/build-handbook.py --pages OWNER/REPO
mkdir -p target/site/handbook
mv target/site/index.html target/site/handbook/index.html
tools/prepare-website.sh
python3 -m http.server 8000 --bind 127.0.0.1 --directory target/site
```

The landing page in `website/` links to `docs/`, built with the current theme from the verified Markdown of the pinned release. The original release download is unchanged. `brand/web/` provides the fonts, logo, favicon, social image and palette. Update the release URL and both SHA-256 digests in `tools/prepare-website.sh` together. The current handbook is built at `handbook/`. It works under a project path or a custom domain. Pages builds derive GitHub links from the repository name. Release builds embed the installer command supplied by `tools/dist.py` instead.

After the repository and downloads are ready for public access, choose **GitHub Actions** under **Settings → Pages**. Under **Settings → Secrets and variables → Actions → Variables**, set the repository variable `GALE_PAGES_ENABLED` to `true`. Run **Gale website** on `main` once. Site changes on `main` and release events rebuild the site. The workflow reads the tag from GitHub’s latest stable release, matching `/releases/latest/download/install.sh`. Publish a stable release with that asset before enabling deployment. For a local simulation, add `--release-tag v1.2.3` to the Pages build. Offline builds use the CLI manifest version. Pull requests build without deployment permissions.
