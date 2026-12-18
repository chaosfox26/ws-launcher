# SPEC-C: UI design spec for the Rust/egui launcher

Status: written 16 Dec 2026 from the C# launcher's web UI. Read-only analysis; nothing in `launcher-linux/` was changed.

## 0. Sources, conventions, and what to know first

**Sources read (all under `launcher-linux/src/Tools/`):**

| Short name | File | What it gives |
|---|---|---|
| `index.html` | `NexusUnleashed.Launcher/web/index.html` (787 lines) | all CSS, markup and JS of the window |
| `BrowserBridge.cs` | `NexusUnleashed.Launcher/BrowserBridge.cs` | how page and host talk (`postMessage` / `message`, WebSocket, `bridge.js` shim) |
| `MainForm.cs` | `NexusUnleashed.Launcher/MainForm.cs` | Windows host: window size, state push, Windows dialog texts, toasts |
| `LinuxLauncher.cs` | `NexusUnleashed.Launcher.Linux/LinuxLauncher.cs` | Linux host: the newer and fuller state payload, CDN probe, Proton, all toast/dialog texts |
| `GtkWindow.cs` | `NexusUnleashed.Launcher.Linux/GtkWindow.cs` | Linux window (1024x708, transparent, undecorated), native folder picker and confirm dialog |
| `LauncherConfig.cs`, `InstallService.cs`, `HttpMirrorSource.cs`, `ProtonDownloads.cs` | same folders | the strings that reach the screen (progress labels, normalisation errors) |

Line references: `index.html:96-101` means lines 96 to 101 of `web/index.html`. `LinuxLauncher.cs:NNN` etc. likewise.

**Units:** CSS px = one egui point (logical px). All coordinates below are window-relative, origin top-left of the 1024x708 window, x to the right, y down. Values tagged **(measured)** come from rendering the real `index.html` headless in Google Chrome 1x with Noto Sans (this machine's `system-ui` fallback, see 5.1); everything else is arithmetic from the CSS.

### 0.1 Read these first (surprises and open points, FAIL LOUDLY)

1. **More than half of the CSS in `index.html` (about 225 of 400 lines) is dead.** It styles a "Server & Tools" panel, title-bar tabs, toggles and a Create Account dialog that are NOT in the markup. Dead ranges: `index.html:24-35` (title-bar tabs), `:67-68` and `:70` (`.btn.blue`, `.btn.purple`, `.btn.play.cancel`), `:90-91` (`.tag`), `:113` (`.mh`), `:122-153` (`.tg`, `.tgpair`, `.tgcell`, `.sb.export`, `.okeys`, `.sep`, `.badge`, `.hostfield`), `:160-165` (`.gd .row`, `.gd .sb`), `:224-242` (`.acct` dialog), `:244-404` (everything from `.pnl` down). **Do not implement any of it.** Section 14 lists exactly what is live.
2. **There are no designed dialogs in the HTML.** Confirm and folder-pick dialogs are native OS dialogs raised by the host (`GtkWindow.cs:179-202`, `MainForm.cs:244,495,663,690`). Errors and info are all toasts. Section 9 gives the exact texts. The dead `.acct` card (`:224-242`) is the only in-page dialog styling that exists and is offered in 9.3 as the look for an in-window confirm if you do not use a native one.
3. **Two hosts send different state.** `MainForm.cs` (Windows, older) does not send `cdnStatus`, `cdnMs`, `cdnDetail`, `appMenu`, `protonOptions...`; `LinuxLauncher.cs` (newer) does. **This spec follows the Linux host as the superset** and says which rows are Linux-only. The Rust Windows build must still run the CDN probe (PLAN.md parity item 4) and so show the LIVE pill; it just never shows the Proton or App menu rows.
4. **No real screenshot of the shipped WebKitGTK render existed.** Pixel numbers below were measured from a headless Chrome render of the same HTML. Text-driven box heights can differ by 1 to 2 px in WebKitGTK or with Segoe UI on Windows. Where it matters, this spec states a nominal size to hard-code (egui should place fixed-size rects rather than rely on font metrics).
5. **Weight 800 is ambiguous.** CSS asks for 800 for buttons. Noto Sans has no ExtraBold; fontconfig on this machine resolves `weight=800` to **NotoSans-Black.ttf** (checked with `fc-match`). Segoe UI on Windows would use Segoe UI Black or Bold. Treat "button face = heavy bold" and pick Bold or Black by eye (button width numbers for both are in 6.6).
6. **egui API facts** were checked against the egui docs through Context7: `ViewportBuilder::with_transparent` + `App::clear_color` for transparency, `with_decorations(false)`, `epaint::Shadow { offset, blur, spread, color }` + `Shadow::as_shape`. **Not confirmed from docs and to be verified against the pinned egui version:** `TextFormat::extra_letter_spacing`, `ViewportCommand::StartDrag`, `ViewportCommand::Minimized`, `Image::rotate`.
7. **The host-to-page JSON field names** (section 12) disappear in Rust (no webview); keep them as the names of the `UiState` fields so that SPEC-A/B mapping stays obvious.

---

## 1. Window

| Property | Value | Source |
|---|---|---|
| Inner size | **1024 x 708** logical px, not resizable | `GtkWindow.cs:21` (`Width=1024, Height=686+22`); `MainForm.cs:27-29,61` (684 + 24 = 708) |
| Frame (the visible "card") | rect (0,0)-(1024,686), i.e. 1024 x 686 | `.win` `index.html:19`; 54 + 556 + 74 + 2 border = 686 |
| Ledge below the frame | y 686..708, 22 px tall; exists only so the brand logo can hang below the frame | `index.html:214` `bottom:-23px` |
| Ledge fill | **Linux: fully transparent** (the page and GTK window are transparent). **Windows C#: opaque `#141519`** (`MainForm.cs:31,62`, window Region rounds the corners). **Rust: use transparent on both** (see 15) and fall back to `#141519` only if the compositor gives no alpha | `GtkWindow.cs:56-68` |
| Frame corner radius | 12 px outer (1 px border `#34383f` inside it, so 11 px inner) | `index.html:19` |
| Window decorations | none; custom title bar | `GtkWindow.cs:49-54` |
| Title / app id | title "Nexus Unleashed"; app id `nexus-unleashed`; (Windows C# form title "Nexus Unleashed Launcher"). Never drawn on screen | `GtkWindow.cs:20,45` |
| Start position | centred on screen | `GtkWindow.cs:69`, `MainForm.cs:59` |
| Window icon | per Look (section 10): `nexus-256.png` / `bezgelor-256.png` etc. | `GtkWindow.cs:105-116` |
| Page background | transparent, no scrollbars (`html,body{overflow:hidden}`) | `index.html:16` |

`.win` is `position:relative; width:1024px; box-sizing:border-box; border:1px solid #34383f; overflow:visible` (`:19`). Everything inside is 1022 px wide and starts at x=1.

## 2. Layout map (window coordinates)

```
y 0     +--------------------------------------------------+  frame border 1px #34383f, radius 12
y 1     | TITLE BAR   54 tall (incl. 1px bottom line)      |  x 1..1023
y 55    +--------------------------------------------------+
        | BANNER      556 tall  (bg.jpg + overlays)        |
        |   progress block pinned to the bottom            |
y 611   +--------------------------------------------------+  footer top line 1px #2a2d34
        | FOOTER      74 tall (incl. 1px top line)         |
y 685   +--------------------------------------------------+  frame bottom border
y 686   (ledge, transparent) .......... logo hangs to y 708
y 708
```

All of these are **(measured)** unless noted:

| Element | x | y | w | h | Notes |
|---|---|---|---|---|---|
| Title bar | 1 | 1 | 1022 | 54 | bottom 1 px line `#2a2d34` at y 54..55 |
| Minimise button | 943 | 12.5 | 30 | 30 | `:44-45`; right edge of the pair is x=1009 (frame inner right 1023 minus `right:14`) |
| Close button | 979 | 12.5 | 30 | 30 | gap between buttons 6 |
| Banner | 1 | 55 | 1022 | 556 | `:49` |
| Progress track | 21 | 566 | 982 | 6 | `.prog` padding `0 20px 12px`; track = x 21..1003 |
| Progress fill (inner) | 22 | 567 | 980 (at 100%) | 4 | track border 1 px |
| Progress label row | 21 | 580 | 982 | 19 | left label left-aligned at x=21, right label right-aligned to x=1003; font 14 px; row height 19 (Noto Sans line height 1.362) |
| Footer | 1 | 611 | 1022 | 74 | |
| Brand logo, Nexus | 351 | 570.34 | 322 | 137.66 | centred on x=512; bottom edge at y=708 |
| Brand logo, Bezgelor | 362 | 509.17 | 300 | 198.83 | centred on x=512; bottom edge at y=708 |
| Play split (Play + gear) | 959 - W | 624.5 | W + 46 | 48 | right edge x=1005 (footer inner right 1023 minus padding 18); vertically centred in the 73 px of footer inside its top line |
| Primary button (Play/Install/Cancel) | 959 - W | 624.5 | W | 48 | W = text width + 76 (see 6.6); (measured) Play = 131.19 |
| Gear (cog) half | 959 | 624.5 | 46 | 48 | |
| Gear menu | 789 | variable | 216 | content-driven | right edge 1005, **bottom edge y=599**, max height 568, min top y=31 |
| Toast | centred on x=512 | top 65 | content, max 715 | content | |

Paint order, bottom to top: frame fill -> title bar -> banner art -> vignette overlays -> progress block -> footer -> brand logo (overlaps banner bottom and footer; `pointer-events:none`) -> title bar controls -> gear menu (z 20) -> toast (z 40). Nothing besides the menu and toast has an explicit z-index except the title bar (5) and its controls (7).

The logo deliberately overlaps the progress label row: Nexus logo spans y 570..708 and x 351..673, so it sits over the lower half of the track at its centre. The labels (x<=~110 on the left, x>=~897 on the right) never collide with it.

## 3. Colour palette

CSS variables (`index.html:7-14`):

| Var | Hex | Use |
|---|---|---|
| `--blue` | `#2aace3` | focus borders, selected radio, brand accent |
| `--blue-d` | `#1f93c6` | (blue button gradient end; dead) |
| `--purple` | `#6c5ce7` | (dead tab accent) |
| `--purple-d` | `#5a4bd6` | dead |
| `--green` | `#6ab004` | Play button top |
| `--green-d` | `#5c9a03` | Play button bottom |
| `--grey` | `#4c4e52` | unused |
| `--ink` | `#eef2f7` | primary text |
| `--muted` | `#9aa3b2` | menu icons, window-control glyphs |
| `--faint` | `#6b7482` | secondary text |
| `--win` | `#1b1d22` | frame background |
| `--bar` | `#141519` | unused as var; equals footer gradient bottom |
| `--line` | `#2a2d34` | title/footer hairlines |
| `--mono` | `ui-monospace,"Cascadia Code",Consolas,monospace` | |
| `--sans` | `"Segoe UI",system-ui,Roboto,sans-serif` | |

Literal colours actually used by live rules (by element):

| Element | Colour(s) | Line |
|---|---|---|
| Frame | fill `#1b1d22`, border `#34383f` | `:19` |
| Title bar | gradient 180deg `#23262d` -> `#191b20`; bottom line `#2a2d34` | `:22-23` |
| Window-control glyphs | `#9aa3b2`; hover bg `rgba(255,255,255,.06)` + glyph `#eef2f7`; close hover bg `#c0392b` + glyph `#fff` | `:44-47` |
| Banner base | `#0a0b0d` | `:49` |
| Vignette | see 6.3 (colours `rgba(10,11,13,.35)`, `rgba(10,11,13,.6)`, `rgba(8,9,11,.45)`) | `:51-53` |
| Progress track | bg `rgba(0,0,0,.55)`, border `rgba(255,255,255,.08)` | `:56` |
| Progress fill | gradient 90deg `#0e9ff2` 0%, `#9ce9ff` 40%, `#9ce9ff` 60%, `#0e9ff2` 100%; glow `rgba(42,172,227,.6)` | `:57` |
| Progress labels | left `#dfe6ee`, right `#c4ccd6`; both shadow `0 1px 3px rgba(0,0,0,.8)` | `:59-60` |
| Footer | gradient 180deg `#1a1c21` -> `#141519`; top line `#2a2d34` | `:62-63` |
| Play button | gradient 180deg `#6ab004` -> `#5c9a03`; text `#fff` | `:69` |
| Cancel (red) | gradient 180deg `#e0574e` -> `#c0392b` (both halves) | `:89` |
| Button shadow | `rgba(0,0,0,.35)` hard 3 px below | `:65,74` |
| Gear seam | dark line `rgba(0,0,0,.28)` (1 px, border-left) + light hairline `rgba(255,255,255,.13)` (1 px, inset 6 px top/bottom) | `:78,80-81` |
| Gear icon | `#fff` at opacity .88 (hover 1.0) | `:85-86` |
| Menu | bg `#20242c`, border `#363b44`, shadow `0 20px 50px rgba(0,0,0,.6)`; row hover `rgba(255,255,255,.05)` | `:96-97,116` |
| Menu text | title `#eef2f7`; sub `#6b7482`; icon `#9aa3b2` | `:117-120` |
| Path / mono boxes | text `#bfe2f2` (path, input) or `#8f9aa8` (read-only boxes); bg `#12151b`; border `#2c313a` (read-only) or `#363b44` (inputs) | `:158,178,205` |
| Select | text `#cfd6e2`, bg `#12151b`, border `#363b44`; focus border `#2aace3` | `:209-211` |
| Radio | ring `#4a5060`; selected ring + dot `#2aace3`; off-row ring `#3a3f4c` | `:172-174,194` |
| Status (Game Dir) | prefix "Status:" `#6b7482`; empty-folder `#7fb4de`; client found `#6ab04c` | `:166,767,769` |
| Mirror button (`.sb`) | bg `#252a33`, border `#3a404b`, text `#dfe6ee`; hover bg `#2e3440` border `#4a515e`; disabled opacity .4 | `:272-275` |
| LIVE pill | live: text `#6fe39a`, border `#2c6b45`, dot `#6fe39a` + glow `#6fe39a`; offline: text `#ff7a7a`, border `#6b2c2c`; checking: text `#8f9aa8`, border `#3a3f4c`; default amber (never shown) text `#e8c15e`, border `#5a4a22` | `:195-204` |
| CDN tag gradient | `#7fd8ff` -> `#b9a8ff` -> `#7fd8ff`; glow `rgba(42,172,227,..)` + `rgba(108,92,231,..)` | `:183-188` |
| CDN detail text | `#8f9aa8` | `:189` |
| Toast | bg `rgba(16,18,22,.94)`, border `#363b44`, text `#dfe6ee`, shadow `0 14px 34px rgba(0,0,0,.55)` | `:219-221` |

## 4. Borders, radii, shadows (summary)

| Element | Border | Radius | Shadow |
|---|---|---|---|
| Frame | 1 `#34383f` | 12 | none |
| Title bar | bottom 1 `#2a2d34` | top corners 12 (use 11) | none |
| Window buttons | none | 7 | none |
| Progress track | 1 `rgba(255,255,255,.08)` | 4 (inner 3) | none; **fill's glow is clipped by the track** (6.4) |
| Footer | top 1 `#2a2d34` | bottom corners 11 | none |
| Play split | none | 6 outer, 0 at the seam | one shared `0 3px 0 rgba(0,0,0,.35)`; while pressed `0 2px 0` |
| Menu | 1 `#363b44` | 9 | `0 20px 50px rgba(0,0,0,.6)` |
| Menu row | none | 6 | none |
| Inputs, path boxes, selects | 1 (colours above) | 6 | none |
| Radio | 2 | circle 15 px | none |
| Pill (status) | 1 | 9 (full pill) | none (dot glows) |
| Mirror button | 1 | 8 | none |
| Toast | 1 `#363b44` | 9 | `0 14px 34px rgba(0,0,0,.55)` |
| Brand logo | none | none | `drop-shadow(0 5px 14px rgba(0,0,0,.55))` (alpha-shaped) |

## 5. Typography

### 5.1 Families

`--sans` = `"Segoe UI", system-ui, Roboto, sans-serif`; `--mono` = `ui-monospace, "Cascadia Code", Consolas, monospace` (`index.html:12-13`). On Linux none of the named fonts are present, so the page renders in **Noto Sans** (system-ui) and **Noto Sans Mono**. `fc-match` on this machine: `system-ui -> NotoSans-Regular`, `monospace -> NotoSansMono-Regular`. Only these Noto weights are installed here: Thin, Light, Regular, Medium, Bold, Black (no SemiBold, no ExtraBold). So CSS weight 600 renders as Bold, 700 as Bold, 800 resolves to Black per fontconfig.

**Recommendation:** embed Noto Sans Regular + Bold (+ Black if you want the button face heavier) and Noto Sans Mono Regular + Bold (all OFL). Use one weight for 600 and 700 (Bold). Do not use egui's default fonts for the sans text; they are visibly narrower (see button widths, 6.6).

### 5.2 Type scale (live rules only)

| Where | Size px | Weight | Letter-spacing | Transform | Family | Colour |
|---|---|---|---|---|---|---|
| Play / Install / Cancel | 19 | 800 | .09em (1.71 px) | UPPERCASE | sans | `#fff` |
| Progress labels (both) | 14 | 400 | 0 | none (right label is the phase with first letter capitalised) | sans, right one `tabular-nums` | `#dfe6ee` / `#c4ccd6` |
| Window-control glyphs | 14 | 400 | 0 | none | sans | `#9aa3b2` |
| Menu row title | 12.5 | 600 | 0 | none | sans | `#eef2f7` |
| Menu row sub | 10 | 400 | 0 | none | sans | `#6b7482` |
| Source option title (`.oa` in menu) | 11.5 | 600 | 0 | none | sans | `#eef2f7` |
| Source option sub (`.ob` in menu) | 9.5 | 400 | 0 | none | sans | `#6b7482` |
| Status pill (`.oa em`) | 9 | inherits 600 | .13em | UPPERCASE | sans | per state |
| CDN tag "Nexus Unleashed" | 10 | 700 | .16em | UPPERCASE | **mono** (inherits from `.srcurl`) | gradient |
| CDN detail | 9.5 | 400 | 0 | none | mono | `#8f9aa8` |
| Path box, mirror path, custom URL field, server field | 9.5 | 400 | 0 | none | mono | `#bfe2f2` (path, fields) or `#8f9aa8` (read-only mirror path, CDN box) |
| Select (language, proton, look) | 11.5 | 400 | 0 | none | sans | `#cfd6e2` |
| Game Dir status / server note (`.st`) | 9.5 | 400 | 0 | none | sans | `#6b7482` |
| "Choose mirror folder..." button (`.sb`) | 12 | 400 | 0 | none | sans | `#dfe6ee` |
| Toast | 12.5 | 400 | 0 | none | sans | `#dfe6ee` |

**Uppercase text** (by CSS `text-transform`): the three primary-button labels, the status pill, and the CDN tag. Nothing else. Menu titles keep mixed case ("Game Directory", "Install a client").

Body defaults: colour `#eef2f7`, `user-select:none` (`:17`); inputs and selects are still editable.

## 6. Components in detail

### 6.1 Title bar (`index.html:22-23,40-47,409-411,509-516`)

- 54 px tall, x 1..1023, gradient `#23262d` -> `#191b20`, 1 px bottom line `#2a2d34`, top corners rounded.
- **Contains no text, no logo, no icon.** Only the two window buttons at the right.
- Buttons: 30x30, radius 7, glyph "-" (U+2013 en dash) and "x" (U+2715 heavy multiplication x), 14 px, `#9aa3b2`. Pinned `right:14px` so they can never be re-flowed (the long comment at `:40-43` explains why; keep them anchored to the right edge). No transition on hover.
- Dragging: `mousedown` (left button) anywhere on the bar except the two buttons sends `drag` (`:509-514`). In egui: on primary press inside the bar rect and not over the buttons, send the viewport StartDrag command.
- Buttons: minimise -> `minimize`; close -> `close` (the host shuts the launcher down; what happens to a running game is host logic, see PLAN.md, not UI).

### 6.2 Banner art (`:49-50,477`)

`bg.jpg` is 1920x1080 and drawn `object-fit:cover; object-position:50% 50%` into 1022x556. Scale = 1022/1920 = 0.53229 -> scaled image 1022 x 574.9; the extra 18.9 px is cropped equally top and bottom. **UV rect = (0, 0.016436) - (1, 0.983564)** (crop 9.45 px at each edge). Pre-scale on load (Lanczos) to physical pixels to avoid bilinear aliasing; egui has no mipmaps.

Image content (for sanity checks): left half dark blue with the skull-and-gear crest at top left, "WILDSTAR" wordmark top centre, red crest top right, characters across the bottom. Layer behind it is `#0a0b0d`.

### 6.3 Vignette overlays (`:51-53`)

Two layers over the art, painted in this order (bottom first). CSS lists the top layer first.

1. **Radial** (`radial-gradient(120% 90% at 50% 40%, transparent 55%, rgba(8,9,11,.45))`): ellipse centred at (511, 55+222.4=277.4) in window coordinates, radii rx = 1.2 x 1022 = 1226.4 and ry = 0.9 x 556 = 500.4. For each pixel d = sqrt(((x-cx)/rx)^2 + ((y-cy)/ry)^2); colour (8,9,11), alpha = 0.45 x clamp((d - 0.55)/0.45, 0, 1). It is very subtle: top corners alpha about .06, bottom corners about .24, bottom centre about .12, nothing in the middle.
2. **Linear** (`linear-gradient(180deg, rgba(10,11,13,.35), transparent 22%, transparent 72%, rgba(10,11,13,.6))`): colour (10,11,13); alpha .35 at y=0 fading to 0 at 22% of height (122 px), 0 until 72% (400 px), then rising to .6 at the bottom (556 px).

Implementation: bake one 1022x556 (or 256x140 and let linear filtering upscale; the gradients are smooth) RGBA texture once and draw it over the art. Or a vertex-coloured `Mesh` grid (about 32x18 vertices) with the alpha formulas above.

### 6.4 Progress block (`:55-60,479-483`)

- Block pinned to banner bottom: x 21..1003, track top y=566 (so 45 px above the banner bottom 611: 12 bottom padding + 19 label row + 8 gap + 6 track).
- **Track:** 6 px tall (border included), bg `rgba(0,0,0,.55)`, 1 px border `rgba(255,255,255,.08)`, radius 4, clips its content.
- **Fill:** 4 px tall inside the border, width = percent of the 980 px inner width, left-aligned; horizontal gradient stretched over the fill's own width: `#0e9ff2` 0%, `#9ce9ff` 40%, `#9ce9ff` 60%, `#0e9ff2` 100%. Width change animates over **.25 s `ease`** (`cubic-bezier(.25,.1,.25,1)`).
- **Glow:** the fill has `box-shadow:0 0 14px rgba(42,172,227,.6)` but the track clips it (`overflow:hidden`), so the only visible glow is a faint blue wash **inside the track just to the right of the fill's right end** (about .3 alpha at the edge fading to 0 over about 14 px, colour (42,172,227), confined to the 4 px strip). At 100% there is no visible glow. Draw exactly that: a 14 px horizontal alpha ramp quad clipped to the track.
- **Labels:** left label at x=21, right label right-aligned at x=1003, both 14 px with text-shadow (see 6.9). Row y 580..599, 8 px below the track.
- Fill and labels are always visible (never hidden). At idle the fill is **100%** (also when no client is installed; see 11).

### 6.5 Footer (`:62-63,484-497`)

74 px tall including a 1 px top line; gradient `#1a1c21` -> `#141519`; bottom corners radius 11 (inside the frame's 12 px corner). The left side is empty (`.bl`, `:92,485`). All content is the brand logo (6.7) and the play split (6.6).

### 6.6 Play split button (`:64-89,489-496`)

One control, two halves: **primary** (label) and **gear** (46 px wide), sharing one shadow. Total height 48. Right edge x=1005.

- **Primary:** font 19 px/800/uppercase, letter-spacing .09em, padding 0 38 px, radius `6 0 0 6`. Width W = text advance + 76. CSS puts the letter-spacing after every glyph including the last, so the text sits 0.85 px left of true centre; ignore that. **Widths (measured with Noto Sans Bold; Black is about 2 to 4 px wider):** PLAY 129 to 131 (measured 131.19 in Chrome), INSTALL about 165 to 169, CANCEL about 160 to 163. Recommended: compute W from the real galley width + 76 so a font change never clips.
- **Gear half:** 46 px wide, same 48 height, radius `0 6 6 0`, `border-left:1px solid rgba(0,0,0,.28)` (so its content area is 45 px), plus a light 1 px hairline `rgba(255,255,255,.13)` just right of the dark line, inset 6 px from top and bottom. Tooltip "Settings" (`title`, `:491`). Icon 18x18, white at .88 opacity, centred (gear path in Appendix A).
- **Background (both halves):** vertical gradient `#6ab004` (top) -> `#5c9a03` (bottom). While installing (state `installing`), **both** halves turn red `#e0574e` -> `#c0392b` (the wrapper gets class `cancel`, `:89,723`), including the gear.
- **Shadow:** a single hard shadow under the pair: the same rounded rect offset 3 px down, `rgba(0,0,0,.35)`. While the mouse button is held on either half it becomes 2 px (`.playsplit:active`, `:87`); the buttons do not move (`:88`).
- **Hover:** primary has none (no colour change, no cursor change besides pointer). Gear hover: icon opacity .88 -> 1 and **rotates 30 degrees**, both over .2 s `ease` (`:85-86`), returns on leave.
- **Disabled:** never disabled.
- **Text by state** (`applyButton`, `:708-724`): installing -> "Cancel"; client found -> "Play"; else "Install".
- Clicks: Cancel -> `cancelInstall`; Play -> `play`; Install -> `install` (`:680-686`). Gear toggles the menu (6.8).

### 6.7 Brand logo (`:214-216,486`)

Centred on x=512, bottom edge on y=708, `pointer-events:none`, drop shadow `0 5px 14px rgba(0,0,0,.55)` shaped by the logo's alpha (it falls into the transparent ledge below the frame and is clipped at y=708). Nexus: 322 px wide (height 137.66, aspect 966x413). Bezgelor: 300 px wide (height 198.83, aspect 1379x914). Image swap per Look in section 10.

### 6.8 The gear menu: container and behaviour (`:94-114,416-472,519-536,698-706`)

- Opens above the Play split: box x 789..1005, **bottom y=599**, width 216, bg `#20242c`, border 1 `#363b44`, radius 9, padding 5, shadow `0 20px 50px rgba(0,0,0,.6)`.
- **Max height `calc(100vh - 140px)` = 568** in the 708 window, so the top never goes above y=31; beyond that it scrolls vertically (thin scrollbar, thumb `#3a3f4c`, transparent track, `overscroll-behavior:contain`). When a scrollbar shows, the content width shrinks from 204 to 194 px (measured).
- Rows are 204 px wide (216 - 2 border - 10 padding).
- **Opens/closes:** the gear toggles it (`:699-706`). Clicking anywhere else in the window (including the title bar, banner and Play button) closes it (`document` click, `:536`). Clicks inside the menu never close it, except Install and picking a "Download GE-Proton" item, which close it explicitly. Closing also **folds every sub-panel shut** (`closeMenu`, `:524-532`). Opening starts folded. No Escape handling, no keyboard navigation, no fade or slide animation (it appears instantly).
- Row order and exact texts are in section 7. Row = 204 x 45 (**measured**; 59 when the sub text wraps to two lines): padding 7 x 8, gap 9, radius 6, icon 15x15 at x+8 coloured `#9aa3b2`, text column 164 px wide, title 12.5 px/600, sub 10 px `#6b7482`. Row hover bg `rgba(255,255,255,.05)`. Cursor pointer.
- Sub-panels (`.gd`, `.src`): `padding:1px 8px 6px` inside the 204 px, so content is 188 px wide at x+8. Indented children use `margin-left:24px` (width 164).

### 6.9 Text-shadow

Progress labels use `text-shadow:0 1px 3px rgba(0,0,0,.8)` (`:59-60`). It matters for legibility over the bright art. egui cannot blur text; see 16.

---

## 7. The gear menu rows, in order (exact texts)

Rows are in DOM order (`index.html:417-471`). Row = icon + title + sub text. Icons are 24-unit SVG outlines (stroke 1.6, `currentColor`, no fill) given in Appendix A.

| # | id | Title | Sub text | Platform | Behaviour |
|---|---|---|---|---|---|
| 1 | `mi-gamedir` | Game Directory | Where WildStar is installed | all | Opens sub-panel 7.1 (always opens, never collapses) **and** sends `pickGameDir` on every click (native folder picker) |
| 2 | `mi-source` | Source | Where Install downloads the game | all | Toggles sub-panel 7.2; when it opens, sends `probeCdn` and scrolls the CDN option into view |
| 3 | `mi-install` | Install a client | Compile a fresh copy into a folder you choose | all | Closes the menu, sends `install`. Always available (even when a client exists) |
| 4 | `mi-lang` | Language | What the client starts in | all | Toggles sub-panel 7.4 |
| 5 | `mi-server` | Server | `Where Play connects`, or `Play connects to <host>` once a host is known | all | Toggles sub-panel 7.5; on open the field is focused and its text selected |
| 6 | `mi-proton` | Proton | `No Proton found`, or `Play uses <active proton folder name>` | **Linux only** (starts `hidden`, shown once the state has a `protonOptions` array, `:459,623-624`) | Toggles sub-panel 7.6; on open sends `listProtonReleases` |
| 7 | `mi-look` | Look | `Nexus Unleashed logo and icon` or `Bezgelor logo and icon` (initial HTML text "Logo and icon") | all | Toggles sub-panel 7.7 |
| 8 | `mi-appmenu` | App menu | `Add Nexus Unleashed to your app menu`, or `In your app menu. Click to remove it` | **Linux only** (starts `hidden`, shown once the state has a boolean `appMenu`, `:471,596-599`) | Click sends `setAppMenu` with `true`/`false` (the opposite of the current value); menu stays open |

Windows Rust build: omit rows 6 and 8 entirely. **(measured, Linux, all 8 rows, nothing expanded):** menu height 400 (y 199..599): rows 45, 45, 59, 45, 45, 45, 45, 59 plus padding. Windows (rows 1-5, 7): 296 (y 303..599).

### 7.1 Game Directory sub-panel (`:418-421,155-166`)

- Path box (`#gd-path`): mono 9.5 px `#bfe2f2` on `#12151b`, border 1 `#2c313a`, radius 6, padding 4 x 6, line-height 1.35, break-anywhere wrapping, max height 44 px then scrolls. Text: the game directory, or **"No folder selected."** (the static HTML text "No install selected." is only the pre-state placeholder).
- Status line (`#gd-status`): 9.5 px, margin-top 4, `#6b7482`:
  - client found: `Status: ` + green `#6ab04c` "client found — ready to Play"
  - no client, folder set: `Status: ` + `#7fb4de` "empty folder — hit **Install** to download the client here" ("Install" bold)
  - no client, no folder: empty.
- Measured: panel 46.8 tall with one-line path.

### 7.2 Source sub-panel (`:423-433,168-211`)

Children in order (x offsets from the panel content left, panel content is 188 wide):

1. **CDN option** (`#opt-cdn`): radio (15 px, ring 2 px `#4a5060`; selected = ring `#2aace3` + 5 px dot `#2aace3`), gap 9, padding 6 x 2. Text column: title "**Nexus Unleashed CDN**" (11.5/600) -> **status pill** on its own line (7.3) -> sub "Downloads the game data (about 17.7 GB), resumes if interrupted" (9.5 px, wraps to 2 lines). Radio selected when mode is neither `custom` nor `mirror`. The whole option dims to **opacity .45** with `cursor:not-allowed` when the CDN is offline (class `off`, toggled at `:744`; it is also `off` in the static HTML until the first state arrives). Clicking it still sets mode `cdn` (sends `setSourceMode "cdn"`).
2. **CDN tag box** (`#src-cdn-url`, 154 wide, margin `1 0 5 24`): mono 9.5 px, bg `#12151b`, border 1 `#2c313a`, radius 6, padding 4 x 6, flex-wrap, gap 4 x 7. Contains the glowing **NEXUS UNLEASHED** tag (7.3) and the **CDN detail** text, wrapping under the tag when too wide. Detail text comes from the host (`cdnDetail`): `build <ver> · <n> files · <x.x> GB` (live), or an error reason: `HTTP <code>`, `no reply in 8 s`, `no internet / DNS`, `cannot connect`, `bad manifest`, or an exception name. Empty while checking. **The raw CDN address is never displayed anywhere.**
3. **Custom option** (`#opt-custom`): radio; title "Custom"; sub "Another mirror's https:// address (with a manifest.json)".
4. **Custom URL field** (`#src-custom-url`): mono 9.5 px `#bfe2f2`, placeholder **"https://…/wildstar-16042/"** (with a real ellipsis character), margin `1 0 3 24`, width 164, padding 4 x 6, border 1 `#363b44` radius 6, focus border `#2aace3`. **Disabled (opacity .45) unless mode is `custom`.** Selecting Custom focuses it. Sends `setSourceUrl` on change and on blur.
5. **Local mirror option** (`#opt-mirror`): radio (`#mirror-radio`), title "Local mirror", sub `#mirror-note` = host-provided note: `Not set` | `Folder is missing` | `No 16042/ folder — this is not a mirror` | `No layouts/ — archives could not be rebuilt` | `No blocks.pack — metadata only, no file content` | `Ready`.
6. **Mirror path box** (`#mirror-path`, `.srcurl`, margin `1 0 5 24`): mono 9.5 px `#8f9aa8`, text = chosen folder or **"No folder chosen."**.
7. **"Choose mirror folder…"** button (`#mirror-pick`, `.sb`): sans 12 px, padding 7 x 13, bg `#252a33`, border `#3a404b`, radius 8, hover bg `#2e3440` + border `#4a515e`. Left-aligned at the panel's content left (no indent; measured 153.7 x 33). Sends `pickMirror`.

Radios and clicks: `setSourceMode(mode)` updates the radios and the field-enabled state locally first, then sends `setSourceMode` with `cdn`, `custom` or `mirror` (`:672-678`). The host may revert it by pushing state.

### 7.3 Status pill and glowing tag (the two special effects)

**LIVE / OFFLINE / CHECKING pill** (`#cdn-status`, `:195-204,199,741-743`):

- A rounded pill on its own line under "Nexus Unleashed CDN": `display:table` (shrinks to content, never wraps), margin `3 0 1 0`, font sans 9 px weight 600 (inherited), letter-spacing .13em, UPPERCASE, padding 1 x 6, border 1 px, radius 9, **transparent background** (only the text, border and dot are coloured). Size (measured): about 98 x 14.8 for "LIVE · 142 MS".
- Text by state: **live** -> `live` + (when `cdnMs` > 0) ` · <ms> ms` (rendered "LIVE · 142 MS"); **checking** -> `checking…` ("CHECKING…"); **offline** -> `offline` ("OFFLINE"). The state comes from `cdnStatus`; if absent it is `live` when `cdnAvailable` else `offline`.
- Colours: live text `#6fe39a`, border `#2c6b45`, with a **6 px round dot** `#6fe39a` before the text (margin-right 5 px, 1 px above baseline) with glow `0 0 6px #6fe39a`; offline text `#ff7a7a` border `#6b2c2c` (no dot); checking text `#8f9aa8` border `#3a3f4c` (no dot). Hover tooltip = `cdnDetail`.
- **No animation** on the pill or the dot (no pulse, no keyframes). Do not invent one.
- The pill's colours are inside a row that dims to .45 when offline, so the OFFLINE pill appears faded as well.

**Glowing "NEXUS UNLEASHED" tag** (`.nxtag`, `:183-190`, markup `:425`):

- Text "Nexus Unleashed" rendered UPPERCASE, mono 10 px, weight 700, letter-spacing .16em (measured width about 114 px).
- Fill is **gradient text**: `linear-gradient(90deg,#7fd8ff,#b9a8ff,#7fd8ff)` at `background-size:200% 100%`, clipped to the glyphs, `color:transparent`. Equivalent: let u in [0,1] be the horizontal position within the text and p the animated phase (0..1); the colour at u is the 3-stop gradient (0 `#7fd8ff`, .5 `#b9a8ff`, 1 `#7fd8ff`) sampled at g = (u + p)/2. At p=0 the text goes `#7fd8ff -> #b9a8ff` left to right; at p=1 `#b9a8ff -> #7fd8ff`.
- **Glow** = two stacked `drop-shadow` filters shaped by the glyphs, colour independent of the gradient. Base (reduced-motion) state: `drop-shadow(0 0 4px rgba(42,172,227,.85)) drop-shadow(0 0 9px rgba(108,92,231,.55))`.
- **Animation `nxglow`**, duration **3.2 s**, `ease-in-out`, `infinite` (applies per keyframe segment, i.e. `cubic-bezier(.42,0,.58,1)` between 0% and 50% and again 50% to 100%):

  | Keyframe | background-position | filter |
  |---|---|---|
  | 0% and 100% | `0% 0` (p = 0) | `drop-shadow(0 0 3px rgba(42,172,227,.7)) drop-shadow(0 0 7px rgba(108,92,231,.4))` |
  | 50% | `100% 0` (p = 1) | `drop-shadow(0 0 6px rgba(42,172,227,1)) drop-shadow(0 0 13px rgba(108,92,231,.75))` |

  With s = eased triangle of time: phi = (t mod 3.2)/3.2; s = ease_in_out(phi < .5 ? 2 phi : 2(1 - phi)). Then p = s; glow 1 blur = 3 + 3s px, alpha = .7 + .3s (colour (42,172,227)); glow 2 blur = 7 + 6s px, alpha = .4 + .35s (colour (108,92,231)). For blur radius R treat gaussian sigma about R/2.
- **`@media (prefers-reduced-motion: reduce)`** (`:190`): animation off; static p=0 with the base filter above. Honour an OS/config reduced-motion switch if available, else always animate.
- It is only on screen while the Source sub-panel is open, so only repaint continuously then.

### 7.4 Language sub-panel (`:446-452`)

A select, width 164 at x+24 (sans 11.5 px, `#cfd6e2`, bg `#12151b`, border 1 `#363b44`, radius 6, padding 5 x 7, focus border `#2aace3`). Options (value -> label): `en` -> **English**, `de` -> **Deutsch**, `fr` -> **Français**. Change sends `setLanguage <value>`. State pushes update it unless it is focused.

### 7.5 Server sub-panel (`:454-457,550-574`)

Text input (`#srv-addr`, `.srcfield`, mono 9.5 px `#bfe2f2`), placeholder **"localhost or play.example.com"**, max length 253, spellcheck off. Behaviour (`saveServer`):
- Enter or blur: trim; empty -> revert to the last saved value; unchanged -> nothing; else send `setHost <value>`, set the row sub text to `Play connects to <value>`, show "Saved." in the note line (`#srv-addr-note`, 9.5 px `#6b7482`) for 2.5 s.
- Escape: revert to the saved value and blur.
- The host normalises (strips scheme, accepts a pasted JSON entry's host) and may toast `Server set to <host>.` or an error (section 13), then pushes the normalised host back; the field takes it unless focused.

### 7.6 Proton sub-panel (Linux only, `:460-462,602-660`)

A select. Options built from state (rebuilt only when the data changes):
1. value "" -> **"Automatic"** or **"Automatic — <active>"** (em dash, spaces around it).
2. one option per found Proton: value = folder path, text = host `label` (`<name>` or `<name> (<version>)`, suffixed ` — system` or ` — downloaded`; newest first).
3. If there are release entries or a note: a group labelled **"Download GE-Proton"** containing (a) a disabled option with the note when present (`Looking for GE-Proton releases…` or `Could not list GE-Proton releases: <reason>`), and (b) one option per not-yet-installed release: value `download:<tag>`, text **`<tag> (<mb> MB download)`**.

Selecting a normal option sends `setProton <path or "">`. Selecting a `download:` item **does not change the selection**, sends `downloadProton <tag>` and closes the menu; the download then runs as a progress job (button turns red "Cancel", label "Getting GE-Proton…", see 11). Row sub text: `Play uses <active>` or `No Proton found`.

### 7.7 Look sub-panel (`:464-469`)

A select with **"Nexus Unleashed"** (`nexus`) and **"Bezgelor"** (`bezgelor`). Change applies **immediately** in the UI (logo swap) and sends `setLook`. See section 10.

### 7.8 App menu row (Linux only)

No sub-panel; see the table. Toast on result: "Nexus Unleashed is in your app menu." / "Nexus Unleashed is out of your app menu." / "App menu: <error>".

---

## 8. Toasts (`:218-222,500,778-784`)

| Property | Value |
|---|---|
| Position | horizontally centred on the frame (x=512), **top y=65** (64 px below the frame's inner top; 10 px below the title bar) |
| Size | content-driven; max width 70% of 1022 = **715 px**; text centred, wraps |
| Box | bg `rgba(16,18,22,.94)`, border 1 `#363b44`, radius 9, padding 9 x 14, shadow `0 14px 34px rgba(0,0,0,.55)` |
| Text | sans 12.5 px, `#dfe6ee`. One-line toast is 37 px tall (17 line + 18 padding + 2 border) |
| Animation | opacity 0 <-> 1 over **.2 s** (both directions) |
| Duration | visible **4200 ms** after the last message; a new toast replaces the text and restarts the 4.2 s timer (no queue, no stacking) |
| Interaction | none (`pointer-events:none`); not dismissible |
| Colour variants | **none**: errors, warnings and info all look the same |

All toast texts are in section 13.

## 9. Dialogs

The HTML draws **no** dialog. The hosts raise native ones. Rust has no WebKit, so use native pickers and either a native or an in-window confirm.

### 9.1 Folder picker (three uses)

Native "select folder" chooser, "create folder" allowed, starts in the given folder if it exists, buttons "_Select" / "_Cancel" (`GtkWindow.cs:181-190`). Window titles (Linux strings, `LinuxLauncher.cs`):

| Use | Title |
|---|---|
| Game Directory | `Pick your WildStar folder (an existing install to Play, or an empty folder to Install into)` (`:458`) |
| Local mirror | `Choose the mirror folder Install compiles from (holds 16042, layouts and blocks.pack)` (`:471`) |
| Install target | `Choose the folder to install into. An empty folder is expected.` (`:525`) |

(Windows C# texts differ slightly: trailing period, "contains 16042\, layouts\ and blocks.pack"; use the Linux ones.) In Rust use a native file-dialog crate such as `rfd` (verify the dependency fits the "single file, nothing to install" rule on both platforms); run it off the UI thread and keep painting.

### 9.2 Confirm dialog (Install only) (`LinuxLauncher.cs:560`, `GtkWindow.cs:192-201`)

Title **"Install"**, body in bold-title-then-text form, buttons OK / Cancel (question icon). Body = `Install WildStar into:\n\n<dir>\n\n<from>`, where `<from>` is one of:

- Local mirror: `From mirror:\n<mirror folder>\n\nThis writes about 13.6 GB and takes a few minutes.`
- CDN or custom URL with data still to download: `Downloads <remaining GB> GB of the <total GB> game data from <source>, checks it, then builds the client (about 16.7 GB, with English, German and French). The download resumes if it is interrupted.`
- CDN or custom URL, data already cached: `The game data from <source> is already downloaded. This builds the client (about 16.7 GB, with English, German and French).`

`<source>` = `the Nexus Unleashed CDN`, or the custom URL's host name. GB figures are decimal with one decimal place (`0.0`).

### 9.3 If you draw the confirm in-window (optional)

Use the dead `.acct` card styling as the established look (`index.html:226-242`): full-frame scrim `rgba(6,8,11,.72)`; centred card, bg `#151920`, border 1 `#363b44`, radius 11, padding 20 x 22 x 18, shadow `0 22px 60px rgba(0,0,0,.7)`, width 330 (widen to about 420 for the long text); title sans 15 px/800 `#e8eef5` letter-spacing .03em; body 11 px `#8794a5` line-height 1.45; button row right-aligned gap 8 using the `.sb` button look (OK = green gradient `#6ab004 -> #5c9a03`, 28 px high, 11.5 px/700/uppercase, as the dead `.gd .sb.go`, `:161-163`). This is a design suggestion, not existing behaviour.

### 9.4 Error and info dialogs

None are used by the Linux host. (The Windows C# host's two blocking dialogs, "WebView2 Runtime required" and "cannot show its interface", exist only because of WebView2 and have no Rust equivalent.) A fatal startup error with no display is a stderr line: "Nexus Unleashed needs a desktop session (no display was found)." (`LinuxLauncher.cs:112`).

---

## 10. Look theming (Nexus vs Bezgelor)

A Look is **only**: the footer logo image, that logo's width, its alt text and subtitle, and the window / taskbar icon. **No colours, gradients, banner art or CSS variables change**; the palette is identical in both looks. (`:577-590`, `GtkWindow.cs:105-116`, `DesktopEntry.cs`.)

| | Nexus Unleashed (`nexus`, default) | Bezgelor (`bezgelor`) |
|---|---|---|
| Logo file | `logo-nexus.png` (966x413) | `logo-bezgelor.png` (1379x914; has a 24 px transparent margin) |
| Drawn width | 322 px (height 137.66) | 300 px (class `.bezgelor`, `:216`; height 198.83) |
| Logo rect | x 351..673, y 570.3..708 | x 362..662, y 509.2..708 (visible art starts about y 514, so it covers more of the banner and the progress label row) |
| Menu subtitle | "Nexus Unleashed logo and icon" | "Bezgelor logo and icon" |
| Alt text | "Nexus Unleashed" | "Bezgelor" |
| Window icon | `assets/nexus-{16,32,48,64,128,256}.png` | `assets/bezgelor-{16,32,48,64,128,256}.png` |

Anything other than `bezgelor` normalises to `nexus` (`LauncherConfig.NormalizeLook`). The Look is stored as `Look` in `config.json`.

## 11. State-driven UI (what each launcher state shows)

Inputs are the host fields in section 12. Defaults before the first state push do not matter in Rust (compute state before first paint).

### 11.1 Primary button + progress area (`applyButton`, `applyProgress`, `applyState`, `:708-776`)

| Launcher state | Button | Colour | Left label | Right label | Fill |
|---|---|---|---|---|---|
| Idle, no client (`clientFound=false`) | **Install** | green | "Not installed" | "" (empty) | 100% |
| Idle, client found | **Play** | green | "Ready to play" | `ver.16042 100%` (two spaces in the JS string collapse to one visible space after the first state push; the static HTML had two NBSPs; use one space) | 100% |
| Installing (`installing=true`): client install **or** a Proton download | **Cancel** (gear half red too) | red | the latest progress `label` | the progress `phase` with its first letter upper-cased: `Prepare`, `Download`, `Compile`, `Done`, `Proton` | the progress `percent`, clamped 0..100, eased .25 s |
| Just after an install/Proton job ends | state push resets to the idle rows above | | | | |

Notes: while installing the labels and fill are driven **only** by `progress` messages; the state push with `installing=true` leaves them untouched. The percentage is never printed as a number. A `progress` message with an empty label shows "Working…". The fill stays at 100% when idle even with no client (it is a full bar, not empty).

Progress labels and phases (exact):
- phase `prepare`: "Reading mirror manifest…"
- phase `download`: "Reading the mirror's file list…"; `Downloading <file> · <done GB, 0.0> / <total GB, 0.0> GB · <n> MB/s`; `Checking <file>…`; `Connection problem (<reason>). Retrying in <n> s…`; "Download complete."
- phase `compile`: "Compiling client…", "Compiling launcher data…" (percent = modules done of 8)
- phase `done`: "Install complete."
- phase `proton` (Linux): "No Proton found: getting GE-Proton…" (started from Play), "Getting GE-Proton…" (from the menu), `Downloading <tag>: <n> of <m> MB`, `Unpacking <tag>…`, `<tag> is ready.`

### 11.2 Menu pieces that change with state

| Piece | Driven by | Result |
|---|---|---|
| CDN pill text/colour, option dimming, tag detail, pill tooltip | `cdnStatus`, `cdnMs`, `cdnDetail`, `cdnAvailable` | 7.2, 7.3 |
| Source radios + custom field enabled | `sourceMode` | 7.2 |
| Custom field text | `customSourceUrl` (not overwritten while focused) | |
| Mirror note + path | `mirrorNote`, `mirrorRoot` (null -> "No folder chosen.") | |
| Game Directory path + status line | `gameDirectory`, `clientFound` | 7.1 |
| Language select | `language` (not while focused) | 7.4 |
| Server field + row sub text | `host` (not while focused) | 7.5 |
| Proton row + select | `protonOptions`, `protonActive`, `protonPath`, `protonReleases`, `protonReleasesNote` | 7.6 |
| App menu row sub text | `appMenu` | 7 |
| Look | `look` | 10 |

CDN probe timing (host side): runs when the page connects, when the Source panel opens (skipped if a result under 20 s old exists), and when the CDN radio is chosen (forced). Timeout 8 s. While probing the host pushes `cdnStatus="checking"`.

### 11.3 Install and Play sequences as the user sees them

**Install (CDN):** click Install (or menu "Install a client") -> if source problem, toast `<problem> (Cog → Source)`; (no UI feedback while the manifest is read) -> folder picker -> checks (client already there; free space) -> confirm dialog -> state `installing` (button Cancel) -> progress -> end toast (result message, 13) + state push back to idle. Free-space rule: 18 GiB needed for a web install (15 GiB local), plus the rest of the mirror when the cache is on the same drive.
**Play (Linux):** no Proton found -> Proton download job (looks like an install), then Play is retried automatically; otherwise toast `Launching WildStar through <proton> → <host>…`. **Play (Windows):** toast `Launching WildStar → <host>…`. The window stays open after Play.

## 12. Host protocol: what the UI sends and receives

Rust has no bridge; map these to a command enum (UI -> core) and a message enum (core -> UI), keeping the names.

### 12.1 UI -> host commands (`send(cmd, value)`, `:505`)

| cmd | value | Sent by |
|---|---|---|
| `drag` | | title bar mousedown (`:509-514`) |
| `minimize` | | min button |
| `close` | | close button |
| `pickGameDir` | | Game Directory row |
| `probeCdn` | | opening the Source panel |
| `setSourceMode` | `cdn` / `custom` / `mirror` | the three radio rows |
| `setSourceUrl` | text | custom URL field change and blur |
| `pickMirror` | | "Choose mirror folder…" |
| `install` | | primary button when label is Install; menu "Install a client" |
| `cancelInstall` | | primary button when label is Cancel |
| `play` | | primary button when label is Play |
| `setLanguage` | `en`/`de`/`fr` | Language select |
| `setHost` | text | Server field (Enter/blur) |
| `setLook` | `nexus`/`bezgelor` | Look select |
| `setAppMenu` | `true`/`false` | App menu row (Linux) |
| `setProton` | path or "" | Proton select (Linux) |
| `listProtonReleases` | | opening the Proton panel (Linux) |
| `downloadProton` | tag | choosing a "Download GE-Proton" item (Linux) |

(`hostReply` is the host-internal answer to a native dialog; not a UI command in Rust.)

### 12.2 Host -> UI messages (handler at `:690-696`)

| type | Fields | Handler | Visible effect |
|---|---|---|---|
| `toast` | `text` | `showToast` (`:778-784`) | shows the toast (section 8) |
| `state` | see 12.3 | `applyState` (`:733-776`) | updates everything in 11.2, then `applyButton` and the idle progress reset |
| `progress` | `phase`, `percent`, `label` | `applyProgress` (`:726-731`) | fill width, left label, right label (11.1) |
| `host` (`op`: `pickFolder` / `confirm`, `id`, `title`, `start`, `text`) | | not handled by the page; the bridge script forwards it to the native window | native dialogs (section 9) |

### 12.3 `state` payload fields the UI reads

`gameDirectory` (string|null), `clientFound` (bool), `installing` (bool), `host` (string), `sourceMode` (`cdn`/`custom`/`mirror`), `customSourceUrl`, `language`, `look`, `appMenu` (bool, Linux only), `mirrorRoot` (string|null), `mirrorNote`, `cdnAvailable` (bool, constant true), `cdnStatus` (`checking`/`live`/`offline`), `cdnMs` (number), `cdnDetail`, `protonPath`, `protonActive`, `protonOptions` [{path,label}], `protonReleases` [{tag,mb}], `protonReleasesNote`. **Sent but unused by the page:** `mirrorReady`, `cdnLabel` ("Nexus Unleashed"), `sourceProblem`.

### 12.4 Every JS function and its visible effect

| Function / handler | Lines | Effect |
|---|---|---|
| `send`, `$` | 505-506 | helpers |
| titlebar `mousedown` | 509-514 | `drag` unless on controls |
| `#min` / `#close` click | 515-516 | `minimize` / `close` |
| `closeMenu` | 524-532 | hides menu, folds all sub-panels |
| `menu` click, `document` click | 535-536 | menu stays open for inside clicks; any outside click closes it |
| `#mi-gamedir` click | 539 | shows Game Dir panel, `pickGameDir` |
| `#mi-source` click | 544 | toggles Source panel; `probeCdn`; scrolls CDN row into view |
| `#mi-lang` click, `langSelect` change | 547-548 | toggles panel; `setLanguage` |
| `#mi-server` click, `saveServer`, keydown, blur | 553-574 | toggles panel + focus/select; save/revert rules in 7.5 |
| `#mi-look` click, `lookSelect` change, `applyLook` | 579-590 | toggles panel; swaps logo, width, subtitle; `setLook` |
| `#mi-appmenu` click, `applyAppMenu` | 594-600 | `setAppMenu`; reveals the row and sets its subtitle |
| `#mi-proton` click, `protonSelect` change, `applyProton` | 606-660 | toggles panel + `listProtonReleases`; rebuilds options; download items close the menu |
| `#opt-cdn`/`#opt-custom`/`#opt-mirror` click, `setSourceMode`, `applySourceMode` | 663-678 | radios, custom field enable/focus, `setSourceMode` |
| `#src-custom-url` change/blur | 666-667 | `setSourceUrl` |
| `#mirror-pick` click | 669 | `pickMirror` |
| `#mi-install` click | 670 | `closeMenu`, `install` |
| `#primary` click | 682-686 | `cancelInstall` / `play` / `install` by label |
| bridge `message` listener | 690-696 | dispatches toast/state/progress |
| `#play-cog` click | 699-706 | toggles the menu (folds panels first) |
| `applyButton` | 708-724 | label + red/green |
| `applyProgress` | 726-731 | fill, labels |
| `applyState` | 733-776 | everything in 11.2, idle progress reset |
| `showToast` | 778-784 | toast text, 4.2 s timer |

## 13. Text catalogue (every string that can reach the screen)

Static labels are in sections 6 to 7. Dynamic strings below are from `LinuxLauncher.cs` unless noted; `{x}` is a placeholder.

**Toasts**
- Startup: `This folder is not writable, so settings are stored at {root}.` (Windows C# longer: `This folder is not writable, so settings are stored per-user at {root} instead of beside the launcher. Move it somewhere writable to keep it self-contained.`)
- Generic: `{cmd} failed: {message}`; `"{cmd}" is not part of the Linux launcher.`
- Folders: `No client here yet — hit Install to put WildStar into this folder.`; `Mirror set. Install will compile from it.`; `That folder is not usable as a mirror: {note}.`
- Source: `The Nexus Unleashed CDN is not serving right now.`; `The Nexus Unleashed CDN is not serving right now. Pick another source.`; `Enter a mirror address under Source first.`; `Torrents are not supported. Enter the https:// address of a mirror folder that has a manifest.json.`; `The custom source must be an http:// or https:// address.`
- Server: `Server set to {host}.`; `That is not a server address or a server-list entry.`; `Enter a server address.`; `That address is too long.`; `"{text}" is not a server address (only letters, digits, '.', '-' and ':' are allowed).`
- Proton: `That Proton is no longer there. Pick another one.`; `Proton: automatic ({name or "none found"}).`; `Proton: {name}. Play will use it.`; `The chosen Proton ({name}) is gone. Cog → Proton to pick another.`; `Proton download cancelled.`; `Proton download failed: {message}`; `{tag} downloaded.`; `{tag} downloaded. Play will use it.`
- App menu: `Nexus Unleashed is in your app menu.`; `Nexus Unleashed is out of your app menu.`; `App menu: {message}`
- Install: `{problem} (Cog → Source)`; `No mirror folder set. Cog → Source → Choose mirror folder.`; `Mirror at {root} cannot be used: {note}. Cog → Source to change it.`; `Could not reach the download source {name}: {message}`; `{dir} already contains a client. Choose an empty folder — this would overwrite it.`; `Only {gb} GB free on that drive; this needs about {gb} GB.`; `Only {gb} GB free beside the launcher; the download needs {gb} GB there.`; `Mirror at {root} could not be opened: {message}`
- Install result: `Compiled a clean WildStar 16042 install. Press Play to launch against {host}.` (+ ` The downloaded game data was removed to free space.`); `Install canceled.`; `No install directory was chosen.`; `Compile finished but WildStar64.exe was not found.`; checksum error from the downloader: `{file} downloaded but its checksum does not match the mirror's manifest, so it was discarded. Try Install again.`
- Play: `No client found. Open the cog → Game Directory to pick an install, or Install one.`; `Launching WildStar through {proton} → {host}…` (Linux) / `Launching WildStar → {host}…` (Windows); `Could not launch the client: {message}`. Linux-only: `This launcher was built without its game starter. Rebuild it with build.sh.` (becomes obsolete in Rust: remove).

Raw CDN host name never shown: any error text goes through `HideCdnHost`, which replaces it with "Nexus Unleashed CDN".

## 14. What is live: quick map from CSS to markup

Live selectors: `.win`, `.titlebar`, `.wctl`, `.page`, `.content`, `.art`, `.vig`, `.prog`, `.track`, `.fill`, `.progrow` (+`.l`, `.r`), `.bottom`, `.btn`, `.btn.play`, `.playsplit` (+ `.cog-side`, `.cancel`), `.bl` (empty), `.menu` (+ `.mi`, `.t .a`, `.t .b`, `.open`), `.gd` (+ `.path`, `.st`, `.show`), `.src` (+ `.opt`, `.radio`, `.ol`, `.oa`, `.ob`, `.srcurl`, `.cdntag`, `.nxtag`, `#cdn-detail`, `.off`, `.oa em` + `.live/.offline/.checking`, `.srcfield`, `.langfield`, `.sb`), `.brandlogo` (+ `.bezgelor`), `.toast`. Everything else in the stylesheet is unused (see 0.1 item 1).

## 15. Animations, transitions, hover, active, focus, disabled (complete list)

| What | Trigger | Spec |
|---|---|---|
| Progress fill width | progress message | .25 s `ease` |
| Gear icon | hover on the gear half | opacity .88 -> 1 and rotate 0 -> 30 deg, .2 s `ease` |
| Toast | show/hide | opacity .2 s; shown 4200 ms |
| CDN tag | always (Source panel open) | `nxglow` 3.2 s ease-in-out infinite (7.3) |
| Play split pressed | mouse down on either half | shadow 3 px -> 2 px, no movement |
| Menu row hover | hover | bg `rgba(255,255,255,.05)` |
| Window buttons hover | hover | bg `rgba(255,255,255,.06)` + brighter glyph; close = `#c0392b` + white glyph; no transition |
| Mirror button hover | hover | bg `#2e3440`, border `#4a515e` |
| Input / select focus | focus | border `#2aace3`, outline none |
| CDN option offline | status offline | opacity .45, cursor not-allowed |
| Custom URL field | mode != custom | opacity .45, disabled |
| Mirror button disabled | never | opacity .4 (rule exists) |
| Menu open/close | gear | no animation |
| Sub-panel fold | row click | no animation |
| Cursors | pointer on rows, buttons, options, window buttons; `not-allowed` on the offline CDN option; text cursor in fields |

There is no hover or disabled state on the primary Play/Install/Cancel button.

## 16. Image assets

| File | Pixels | Bytes | Used for |
|---|---|---|---|
| `web/bg.jpg` | 1920 x 1080, baseline JPEG, q100 | 855,050 | banner art (6.2) |
| `web/logo-nexus.png` | 966 x 413, RGBA, fully used alpha | 537,526 | footer logo, Nexus look |
| `web/logo-bezgelor.png` | 1379 x 914, RGBA, content bbox 24..1355 x 24..890 | 429,679 | footer logo, Bezgelor look |
| `NexusUnleashed.Launcher/app.ico` (beside `web/`, not inside it) | 6 sizes: 256, 128, 64, 48, 32, 16 | 139,202 | Windows window/exe icon |
| `NexusUnleashed.Launcher.Linux/assets/nexus-{16,32,48,64,128,256}.png` | square, those sizes | 0.8 to 73 KB | window icon + desktop-entry icon, Nexus look |
| `assets/bezgelor-{16,32,48,64,128,256}.png` | square, those sizes | 0.9 to 89 KB | same, Bezgelor look |
| `launcher-linux/branding/` | `nexus-unleashed-logo.original.png` 1997x854; `bezgelor-logo-v2.png` 1379x914; `bezgelor-icon.png` 1024x1024; `icon/{16,24,32,48,64,128,256,512}.png` | | masters; not loaded at runtime |

The Rust project must carry its own copies (`include_bytes!`); `launcher-rs/` has no `assets/` folder yet.

## 17. Hard in egui, and the closest practical approach

| Effect (where) | Difficulty | Approach |
|---|---|---|
| Transparent, undecorated, rounded window (frame, logo ledge) | medium | `ViewportBuilder::with_transparent(true).with_decorations(false).with_resizable(false).with_inner_size([1024.0,708.0])`; `App::clear_color` returns fully transparent; no opaque `CentralPanel` frame; paint the frame yourself (`#1b1d22`, 1 px `#34383f`, radius 12). Verified in docs. On KDE Wayland GTK needed an empty titlebar hack; winit/egui should not. If no compositor alpha, paint `#141519` in the ledge. |
| Window drag / minimise / close | easy | viewport commands (StartDrag, Minimized, Close); verify names on the pinned egui |
| Vertical and horizontal gradients (title bar, footer, buttons, progress fill) | medium | no gradient fill in egui; build an `epaint::Mesh` with per-vertex colours (a fan from the rect's centre with colours computed at each vertex is exact for a linear gradient). Write one helper `gradient_rrect(rect, radii, stops, dir)` and use it everywhere. Edge antialiasing: add a 1 px feathered ring or draw a 1 px stroke at the edge colour. Or bake 1xN gradient textures. |
| Per-corner radii (title bar top only, footer bottom only, split button halves, fill's left end) | easy | `CornerRadius` per corner for solid shapes; for gradient meshes generate the rounded outline yourself. |
| Gradient borders | not needed | none live (the tab bump `:34-35` is dead) |
| Hard 3 px button shadow | trivial | draw the same rounded rect, offset 3 px down, `rgba(0,0,0,.35)`, first |
| Blurred box-shadows (menu `0 20 50`, toast `0 14 34`) | easy | `epaint::Shadow { offset, blur, spread, color }` and `Shadow::as_shape(rect, radius)` (verified). The blur falloff differs slightly from CSS; fine. |
| Progress glow (clipped to the track) | easy | an alpha-ramp quad (about .3 -> 0 over 14 px) right of the fill end, clipped to the track |
| Vignette / radial gradient | easy | one baked texture or a vertex-coloured grid (6.3) |
| `object-fit:cover` | trivial | UV rect `(0,.016436)-(1,.983564)` |
| `text-shadow:0 1px 3px` on progress labels | medium | no text blur: paint the galley 2 to 3 times in `rgba(0,0,0,.35..0.5)` at offsets (0,1), (1,1), (-1,1), (0,2), then the real text; or bake. Needed for legibility over the art. |
| Gradient text + animated glow on the CDN tag | **hard** | (a) per-glyph colour: layout the text char by char (or one `LayoutJob` section per char) with colours from the 3-stop gradient sampled at (u+p)/2; (b) glow: at startup render the tag text to an alpha bitmap (ab_glyph/`image`), gaussian-blur it twice (sigma about R/2 for R = 3..6 and 7..13), upload two textures; each frame draw them tinted (42,172,227) and (108,92,231) with alpha from the keyframe table, centred on the text, then the gradient text on top. Cheaper fallback: eight offset copies at radius 1 and 2 px with decreasing alpha. Repaint at about 30 fps only while the Source panel is open. |
| Logo `drop-shadow(0 5px 14px)` | medium | bake once: blur the logo's alpha (sigma 7), tint black x .55, draw offset (0,5) under the logo; or skip (low visual value) |
| Letter-spacing (.09em, .13em, .16em) | medium | use `TextFormat::extra_letter_spacing` if the pinned egui has it (not confirmed from docs), else lay out glyph by glyph |
| `text-transform:uppercase` | trivial | `to_uppercase()` |
| Font weights 600/700/800 | medium | egui picks by loaded font; register separate `FontFamily::Name` entries for Regular, Bold (600/700) and optional Black (800), plus Mono Regular/Bold |
| Gear icon rotation on hover | medium | draw the gear as a texture (rasterise the SVG once via `egui_extras`/resvg) and rotate with `Image::rotate` (verify) or a rotated mesh; animate with `ctx.animate_bool_with_time(id, hovered, 0.2)` |
| SVG-style outline icons in the menu | easy | rasterise the Appendix A paths with `egui_extras`' SVG loader, tint `#9aa3b2`; or hand-draw polylines |
| Select / dropdown | easy | `egui::ComboBox` restyled to the field look (164 wide, `#12151b`, border `#363b44`, radius 6) |
| Text inputs with focus border | easy | `TextEdit` inside a custom `Frame`; border switches to `#2aace3` on focus |
| Radio buttons | easy | custom-paint: 15 px circle, 2 px ring, 5 px dot |
| Thin scrollbar in the menu | easy | `ScrollArea::vertical().max_height(568)` and set `style.spacing.scroll` thin and floating |
| Outside-click close, cog toggles | medium | menu as an `egui::Area` at `Order::Foreground`; close when a primary press lands outside both the menu rect and the gear rect; the gear click toggles and must not immediately reopen |
| Native folder picker / confirm | not egui | `rfd` or similar, off the UI thread (9.1) |
| Auto-sizing rows | medium | CSS row heights are text-driven (45 / 59). In egui set explicit row heights by wrapping text to the 164 px column and measuring the galley (title 12.5 px + sub 10 px + 14 px padding); do not use fixed 45 |
| Layout that depends on exact font metrics | risk | hard-code the fixed rects in section 2 and let only text-driven boxes (menu rows, toast) measure themselves |
| backdrop-filter, `filter: blur()` | **not used anywhere** | the page has no backdrop blur and no CSS `blur()` filter; all blur is box-shadow or drop-shadow |

Recommended egui structure: one `CentralPanel::default().frame(Frame::NONE)` painting everything through `ui.painter()` into the section 2 rects with `ui.interact(rect, id, Sense::click())` for hit-testing; the menu and toast as foreground `Area`s anchored `RIGHT_BOTTOM` at offset (-19, -109) from the 1024x708 window (menu right 1005, bottom 599) and `CENTER_TOP` at y=65.

## 18. Windows build and Linux build differences (UI only)

- Menu rows 6 (Proton) and 8 (App menu) exist only in the Linux build (`cfg(target_os)`); Windows has 6 rows (Game Directory, Source, Install a client, Language, Server, Look), menu height about 296.
- Play toast text differs (no "through <proton>").
- Everything else is identical: size, colours, Looks, pill, tag, toasts.
- The Windows C# host never sent CDN status; the Rust Windows build must (PLAN.md item 4), so the LIVE pill is the same on both.
- Window icon: `app.ico` on Windows, the PNG set on Linux.

---

## Appendix A: icon SVGs (24 x 24 viewBox)

Menu icons are 15 px in the menu (17 px in the unused base `.mi`), `stroke="currentColor"`, `stroke-width="1.6"`, `fill="none"`, colour `#9aa3b2`.

- Game Directory (`:417`): `<path d="M3 7h6l2 2h10v10H3z"/>`
- Source (`:422`): `<path d="M12 3v10M8 11l4 4 4-4M5 20h14"/>`
- Install a client (`:442`): `<path d="M12 3v12M7.5 10.5 12 15l4.5-4.5M4 20h16"/>`
- Language (`:445`): `<path d="M3 5h11M9 3v2c0 5-2.5 8-6 9M6 10c0 3 3 5.5 8 6M14 20l4-9 4 9M15.5 17h5"/>`
- Server (`:453`): `<rect x="3" y="4" width="18" height="6" rx="1.5"/><rect x="3" y="14" width="18" height="6" rx="1.5"/><path d="M7 7h.01M7 17h.01"/>`
- Proton (`:459`): `<path d="M12 3l8 4.5v9L12 21l-8-4.5v-9z"/><path d="M12 12l8-4.5M12 12v9M12 12L4 7.5"/>`
- Look (`:463`): `<circle cx="12" cy="12" r="8.5"/><path d="M12 3.5a8.5 8.5 0 0 0 0 17z" fill="currentColor" stroke="none"/>` (left half filled)
- App menu (`:471`): `<rect x="4" y="4" width="6" height="6" rx="1"/><rect x="14" y="4" width="6" height="6" rx="1"/><rect x="4" y="14" width="6" height="6" rx="1"/><path d="M17 14v6M14 17h6"/>`

Gear (play split, `:494`; filled, `fill="currentColor"`, no stroke, drawn 18 x 18, white, opacity .88):

`<path d="M19.43 12.98c.04-.32.07-.65.07-.98s-.03-.66-.07-.98l2.11-1.65a.5.5 0 0 0 .12-.64l-2-3.46a.5.5 0 0 0-.61-.22l-2.49 1a7.3 7.3 0 0 0-1.69-.98l-.38-2.65A.49.49 0 0 0 14 2h-4a.49.49 0 0 0-.49.42l-.38 2.65c-.61.25-1.17.58-1.69.98l-2.49-1a.5.5 0 0 0-.61.22l-2 3.46a.5.5 0 0 0 .12.64l2.11 1.65c-.04.32-.07.65-.07.98s.03.66.07.98l-2.11 1.65a.5.5 0 0 0-.12.64l2 3.46c.13.22.39.3.61.22l2.49-1c.52.4 1.08.73 1.69.98l.38 2.65c.04.24.25.42.49.42h4c.24 0 .45-.18.49-.42l.38-2.65c.61-.25 1.17-.59 1.69-.98l2.49 1c.22.08.48 0 .61-.22l2-3.46a.5.5 0 0 0-.12-.64l-2.11-1.65zM12 15.5A3.5 3.5 0 1 1 12 8.5a3.5 3.5 0 0 1 0 7z"/>`

Window-control glyphs: paint minimise as a horizontal line about 8 px wide, 1.5 px thick, centred; close as an X about 9 x 9 px, 1.5 px strokes, both `#9aa3b2` (hover `#eef2f7`, close hover `#fff`). (The page used font glyphs U+2013 and U+2715 at 14 px.)

## Appendix B: Rust constants block

```rust
// Window / frame
const WIN_W: f32 = 1024.0; const WIN_H: f32 = 708.0; const FRAME_H: f32 = 686.0;
const TITLE_Y: f32 = 1.0;  const TITLE_H: f32 = 54.0;
const BANNER_Y: f32 = 55.0; const BANNER_H: f32 = 556.0;
const FOOTER_Y: f32 = 611.0; const FOOTER_H: f32 = 74.0;
// Colours
const WIN_BG: [u8;3]   = [0x1b,0x1d,0x22];   const WIN_BORDER: [u8;3] = [0x34,0x38,0x3f];
const LINE: [u8;3]     = [0x2a,0x2d,0x34];   const BANNER_BASE: [u8;3] = [0x0a,0x0b,0x0d];
const TITLE_TOP: [u8;3]= [0x23,0x26,0x2d];   const TITLE_BOT: [u8;3] = [0x19,0x1b,0x20];
const FOOT_TOP: [u8;3] = [0x1a,0x1c,0x21];   const FOOT_BOT: [u8;3] = [0x14,0x15,0x19];
const GREEN_TOP: [u8;3]= [0x6a,0xb0,0x04];   const GREEN_BOT: [u8;3] = [0x5c,0x9a,0x03];
const RED_TOP: [u8;3]  = [0xe0,0x57,0x4e];   const RED_BOT: [u8;3]   = [0xc0,0x39,0x2b];
const BLUE: [u8;3]     = [0x2a,0xac,0xe3];
const INK: [u8;3]      = [0xee,0xf2,0xf7];   const MUTED: [u8;3] = [0x9a,0xa3,0xb2];
const FAINT: [u8;3]    = [0x6b,0x74,0x82];
const MENU_BG: [u8;3]  = [0x20,0x24,0x2c];   const MENU_BORDER: [u8;3] = [0x36,0x3b,0x44];
const FIELD_BG: [u8;3] = [0x12,0x15,0x1b];
const PATH_TXT: [u8;3] = [0xbf,0xe2,0xf2];   const RO_TXT: [u8;3] = [0x8f,0x9a,0xa8];
// Progress
const FILL_STOPS: [(f32,[u8;3]);4] = [(0.0,[0x0e,0x9f,0xf2]),(0.4,[0x9c,0xe9,0xff]),(0.6,[0x9c,0xe9,0xff]),(1.0,[0x0e,0x9f,0xf2])];
const TRACK_X: f32 = 21.0; const TRACK_Y: f32 = 566.0; const TRACK_W: f32 = 982.0; const TRACK_H: f32 = 6.0;
// Footer
const SPLIT_RIGHT: f32 = 1005.0; const SPLIT_Y: f32 = 624.5; const SPLIT_H: f32 = 48.0; const COG_W: f32 = 46.0;
const LOGO_BOTTOM: f32 = 708.0; const LOGO_CX: f32 = 512.0;
const LOGO_W_NEXUS: f32 = 322.0; const LOGO_W_BEZ: f32 = 300.0;   // heights from aspect: 413/966, 914/1379
// Menu
const MENU_RIGHT: f32 = 1005.0; const MENU_BOTTOM: f32 = 599.0; const MENU_W: f32 = 216.0; const MENU_MAX_H: f32 = 568.0;
// Toast
const TOAST_TOP: f32 = 65.0; const TOAST_MAX_W: f32 = 715.0; const TOAST_MS: u64 = 4200; const TOAST_FADE_S: f32 = 0.2;
// Effects
const NXGLOW_PERIOD_S: f32 = 3.2; const PROGRESS_EASE_S: f32 = 0.25; const GEAR_HOVER_S: f32 = 0.2;
```

## Appendix C: how the measurements were taken

A throw-away copy of `index.html` with a stub `window.chrome.webview` was loaded in headless Google Chrome (1024 x 708, device scale 1) and fed synthetic `state`, `progress` and `toast` messages; element rectangles came from `getBoundingClientRect` and screenshots were inspected by eye. The harness lived in the session scratchpad, not in the project, and can be rebuilt in a few lines from the description above. Fonts: Noto Sans / Noto Sans Mono (the machine's fallback for the CSS stack). Windows with Segoe UI will have slightly different text-driven heights.
