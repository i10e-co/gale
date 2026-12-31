# Gale Upwind

[Brand guide (PDF)](brand-guide.pdf) · [CSS](web/palette.css) · [JSON](palette.json) · [Swatches](palette.ase)

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="web/horizontal-sky-transparent.svg">
  <img src="web/horizontal-blue-transparent.svg" width="320" alt="Gale">
</picture>

Use the outlined horizontal SVG at 120 px or wider. Keep a stem width of clear space. Use Blue on White, Sky on Night, and the stacked masters for tall covers. For smaller spaces use the pennants, not a scaled-down wordmark.

- `web/` contains the assets published with the site, including the adaptive favicon, touch icon and 1200 × 630 social preview. The site also serves the favicon at `/gale.svg`.
- The 1024 px profile PNGs include room for a round crop. The editor-specific 32 px pennants in [VS Code](../editors/vscode/icons/) have wider spacing for small sizes.
- Inter and JetBrains Mono are the Latin variable WOFF2 builds from `@fontsource-variable/inter` and `@fontsource-variable/jetbrains-mono` 6.0.2. Redistribute them with their respective [Inter](web/inter-OFL.txt) and [JetBrains Mono](web/jetbrains-mono-OFL.txt) SIL Open Font Licenses.

After changing the palette, wordmark or favicon, [regenerate the offline handbook](../docs/site/). The standalone handbook uses locally available fonts and does not require a network connection.
