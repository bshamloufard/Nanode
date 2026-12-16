# iOS colour

Written 2026-12-06. For whoever adds or changes a screen in the iOS app.
It covers colour and everything made of colour: surfaces, text, state,
edges, shadows, gradients and glass. Decision
[0023](decisions/0023-ios-colour-language.md) records what was decided and
why; this document is how to work inside it.

Every colour is written in one file, `ios/App/DesignSystem/Palette.swift`.
If this document and that file disagree, the file is what ships: fix
whichever is wrong.

## Contents

1. [The three rules](#1-the-three-rules)
2. [Grey: places, text, overlays](#2-grey)
3. [Hue: the four signals](#3-hue)
4. [The exceptions](#4-the-exceptions)
5. [Depth, edges and shadows](#5-depth-edges-and-shadows)
6. [Gradients](#6-gradients)
7. [Glass](#7-glass)
8. [Controls](#8-controls)
9. [The terminal](#9-the-terminal)
10. [Code](#10-code)
11. [Adding or changing a colour](#11-adding-or-changing-a-colour)
12. [What this replaced](#12-what-this-replaced)
13. [Sources](#13-sources)

## 1. The three rules

1. **Grey is the material.** Every place and every word is a solid
   neutral with no chroma, written as an OKLCH lightness. Nearer is
   lighter. A place is told from the one behind it by lightness alone.
2. **Hue is a signal.** A hue says whose turn it is or how something
   ended, and nothing else. It goes on a mark (a dot, a glyph, a sign),
   never on a surface, an outline or a sentence. A screen names a tone,
   never a hue.
3. **Nothing glows.** Depth is lightness. A shadow falls only under what
   floats, straight down, in black. A gradient only ever hides something.

A screen that follows them is grey with a few points of colour, and each
point can be read: blue, the agent is working; amber, it is your turn;
green, it went well; red, it did not.

The test for any change is to cover the colour. If the screen still says
the same thing in its words and glyphs, the colour is a signal and may
stay. If nothing at all was lost, it was decoration: take it out. If the
meaning was lost, the words are missing: add them first.

## 2. Grey

OKLCH lightness is perceptual: a step of 0.05 looks like the same step
anywhere on the scale. That is why the ladder is written in it
(`Color(grey: 0.20)`) and not in hex.

### Places

Four solid greys, back to front.

| Token | L | sRGB | What it is |
|---|---|---|---|
| `backdrop` | 0.115 | `#050505` | What panels slide over. The terminal is drawn on it. (The thread list has no place of its own: it sits on the main panel, blurred.) |
| `background` | 0.145 | `#0A0A0A` | A panel or a system sheet. A well shows it through a card. |
| `card` | 0.20 | `#161616` | A card on a panel. |
| `raised` | 0.25 | `#222222` | One step nearer than a card: a text field, the user's own words, a thumbnail's plate. |

- No place has a border, a shadow or a tint of its own. A card is set
  apart from its panel by 0.055 of lightness and by its shape.
- There is no fifth. Something nearer than `raised` is a control, and a
  control is an overlay.
- A panel inside a card or a sheet is `fillQuiet` (an overlay), not a new
  grey.

### Text

Five solid greys and no others. Never an opacity, so a word is the same
colour wherever it sits. Each is cut to a contrast floor: APCA Lc,
measured on `raised`, the lightest place text sits on. It is a point or
two higher on every place behind.

| Token | L | sRGB | Lc | Use |
|---|---|---|---|---|
| `text` | 0.96 | `#F2F2F2` | 97 | Titles, and what is being read now. |
| `textStrong` | 0.86 | `#D1D1D1` | 76 | Long reading text and values: just under full strength, so a page of it does not glare. |
| `textSecondary` | 0.78 | `#B7B7B7` | 61 | Supporting lines: subtitles, details. The floor for anything that must be read. |
| `textTertiary` | 0.69 | `#9B9B9B` | 46 | Labels, captions, placeholders: read at a glance, never the only place a fact is. |
| `textFaint` | 0.59 | `#7D7D7D` | 31 | Chevrons, disabled labels, hints, the idle mark. |
| `onPrimary` | 0.145 | `#0A0A0A` | 98 | Text and glyphs on the light fill of a primary action. |

The floors are APCA's: 90 preferred and 75 the least for body text, 60 for
other text meant to be read, 45 for large text and fine icons, 30 for
placeholders and disabled text, 15 for a line that only has to be seen.

- What the user must read is `textSecondary` or above. A caption that
  becomes a warning steps up to it (`cardCaption(flag:)` does this).
- Pick by job, not by taste. If a level between two of these seems
  needed, the hierarchy is asking colour to do the work of size or
  weight.
- No screen writes `.opacity()` on text, or passes a `Color` it mixed
  itself.

### Overlays

The only translucent colours: white, or a card's grey, over what is there. They are for
controls and lines that sit on any place and on glass, where a solid grey
would be right on one of them and wrong on the rest.

| Token | Value | Use |
|---|---|---|
| `fillQuiet` | white 6% | A pressed or selected row; a panel inside a card or a sheet; a disabled button. |
| `fill` | white 10% | Chips, keys, secondary buttons, round controls inside a bar. |
| `fillStrong` | white 18% | `fill`, pressed or switched on. |
| `hairline` | white 10% | Dividers and the edge of imagery, one pixel wide. |
| `shade` | `card` 75% | The pill that floats over a thread's pictures ([section 7](#7-glass)). |

Solid when the place is known; an overlay when it is not.

## 3. Hue

Four signals, one colour each, and a fifth state with no hue.

| Tone | Says | OKLCH | sRGB | Lc |
|---|---|---|---|---|
| `agent` | The agent is working or driving the machine. | 0.72 0.15 250 | `#52A9FE` | 51 |
| `user` | The user's turn: a decision, the user driving, a warning to read. | 0.80 0.15 72 | `#F8AC3D` | 64 |
| `done` | Done, connected, added. | 0.73 0.15 152 | `#50C277` | 56 |
| `failed` | Failed, offline, removed, destructive. | 0.70 0.19 23 | `#FF6364` | 45 |
| `idle` | Asleep, nothing happening. | `textFaint` | `#7D7D7D` | 31 |

- Each sits near its hue's own natural lightness, so amber is the
  lightest and red and blue are deeper. Four hues forced to one lightness
  and one chroma read as pastels, and red stops reading as red.
- All four are inside sRGB, so every display shows the same colour, and
  all clear Lc 45 on `raised`, the floor for a small glyph.
- The hues are private to `Palette.swift`. A screen cannot write `blue`.
  It writes `Tone.agent.color`, or better, passes a `Tone` to a component
  (`StatusLabel`, `HeaderStatus`, `.flagged(_:)`). A colour therefore
  always has a reason, and the reason is in the code.

**Colour a mark, never a sentence.** A mark is the smallest thing that
can carry the signal:

- a dot (`StatusDot`, `RingingDot`): the connection, the machine;
- the status mark (`StatusMark`): what a thread is doing, in its header
  and in the thread list; a running step or helper, a decision, a turn's
  end; shaded
  ([exception 6](#4-the-exceptions));
- a glyph (`StatusLabel`, `.flagged(_:)`): a warning on a line;
- a sign: the `+14` and `−6` of a change, the `+` and `-` that open a
  diff's lines;
- the sign of how a step, a task or a helper ended: the small cross
  beside "3 failed".

The words beside it stay grey. A sentence in a hue is harder to read and
says nothing the mark has not said. And a mark never stands alone: words
beside it, or its VoiceOver label, say the same thing.

Never:

- a wash of a hue under a card, a panel, a row or a button;
- a hue as an outline or a ring, on a surface or on glass;
- a tinted button, chip or badge, or a glyph on a tinted plate;
- a hue in a shadow, a glow or a gradient;
- a hue for a link, a selection or a brand moment. A link is underlined
  text, a selection is a lighter grey, and the app's tint is `text`.

There is no accent colour. Emphasis is lightness
([section 8](#8-controls)).

How much: a screen at rest shows one or two marks. A failed thread shows
more (its header, its step, its notice, its last line), each of them
small. A block of colour on a screen means something is wrong.

A change of state cross-fades the mark over 0.6 s (`Motion.tone`); the
status mark instead morphs into its next shape over 0.8 s, and its
colour moves with it. Nothing else animates a colour.

## 4. The exceptions

The complete list of places where a hue is more than a mark. Adding to it
is a decision ([section 11](#11-adding-or-changing-a-colour)), not a
judgement made on one screen.

1. *None.* This was an edge in the colour of whoever controls the
   machine: first a ring round its screen, then the side of its block.
   Both are gone ([decision 0035](decisions/0035-ios-machine-is-a-block.md)),
   and no edge in the app has a hue.
2. **A diff's rows.** A run of added or removed lines sits on a solid
   dark tint: `rowAdded`, oklch(0.23 0.035 152), `#0F2215`; `rowRemoved`,
   oklch(0.22 0.04 23), `#2B1312`. Here the tint is the data. The code
   stays `textStrong` (Lc 77 on both), and only the sign takes the
   signal.
3. **A destructive action's label.** "Delete account", "Unlink GitHub":
   the label (and, in a settings row, its glyph) is the failed red on the
   ordinary neutral fill, as the system's own destructive actions are.
4. **A switch that is on** is the done green, as the system's is.
5. **The user's pointer.** While the user controls the machine, their
   pointer on its screen is an arrow in the user's colour with a small
   "You" tag filled with it (`PointerMark`, decision 0024). It lies over
   content the app does not colour and has to be found on any page, so
   the tag is a filled plate and not a grey word.
6. **The status mark's faces.** The status mark (`StatusMark`,
   decision 0027) is a few small blocks seen from above, and each face
   is shaded from one fixed light along a ramp of one palette: in
   shadow, deep, bright, pale (`StatusMarkPalette.swift`, OKLab). The
   palettes are the four signals and two greys, so the hue still has its
   reason: blue the agent working, amber the user's turn, green done,
   red failed, grey resting, stopped, offline or waiting. Working plays
   one of four loops (decision 0030), all in the same blue: the loop
   is variety, never a sign of what the work is. The shading is
   the form, not a sheen: without it the blocks read as a flat blot at
   16 pt. The machine's block while it is off (`Slab`) is shaded the
   same way, in the quiet grey; the two are the only shaded things in
   the app. No glow, no outline,
   nothing behind it, and it is drawn on nothing but its own clear
   layer. The dots elsewhere stay flat.
7. **A model provider's mark.** Beside a provider's name in Settings
   (Claude, OpenAI), its maker's own mark, as issued (`ProviderMark`):
   Claude's spark in Clay `#D97757`, the one colour Anthropic issues it
   in; OpenAI's Blossom, which has no colour, in `textStrong`. A
   maker's mark may not be recoloured, so it is not greyed as the rest
   of the app's branding is. It names the provider and says nothing
   else: what runs the provider's models is in the words beside it, and
   a state needing the user takes the usual mark. Only at row size (20
   to 26 pt), on a card, never on a button or in a sentence.

Content is not the app's colour at all: the terminal
([section 9](#9-the-terminal)), code ([section 10](#10-code)), the machine's screen, a recording, a
screenshot, a PDF. The app frames them with a hairline and leaves them
alone. `Color(hex:)` exists for sample content only.

## 5. Depth, edges and shadows

- **Depth is lightness.** Farther is darker, nearer is lighter: backdrop,
  panel, card, raised. It says what a shadow would say, in a way that
  survives on near-black, where a shadow barely shows.
- **No border on a surface.** A card, a panel, a field and a button have
  no stroke. Neighbouring surfaces differ in lightness or are separated
  by space.
- **The hairline** has two jobs: a divider between rows of one card, and
  the edge of what its place cannot set apart by lightness. That is
  imagery, the machine's screen among it (its own colours could run
  into the place). White at 10%, one device pixel.
- **Shadows** are cast only by what floats over content. There are two,
  and each is two layers:

  | Token | Under | Contact | Ambient |
  |---|---|---|---|
  | `.bar` | Floating bars, the toast | black 35%, radius 1, y 1 | black 32%, radius 12, y 6 |
  | `.sheet` | A panel that slides over another | black 45%, radius 1, y 1 | black 45%, radius 28, y 12 |

  Light comes from above, so both layers fall straight down. The tight
  one pins the edge to what is under it; the wide one says how far up the
  thing floats. Black only. A press changes a fill and never a shadow:
  the light did not move.

## 6. Gradients

There is one, and it is a mask: it changes how much of something shows,
never its hue.

- **The shimmer** (`ShimmerText`). A band of the text grey, clear at
  both ends, sweeping across "Thinking" and seen only through its
  letters. With Reduce Motion it is a still grey.

Its ramp is eased (a smoothstep over thirteen stops), not linear: a
straight ramp shows a line where it starts and where it ends.

Where content scrolls under a header or a bottom bar it is not faded by a
gradient of ours: it blurs out in the system's scroll edge effect, soft
style (`scrollEdgeEffectStyle(.soft, for: .all)` at the root). A bar
joins it by being placed with `safeAreaBar`, not `safeAreaInset`, and
the effect is the material, not a colour: it takes no hue and no tint.

The status mark's shaded faces are not a gradient in this sense: they
are light on a solid, and listed on their own
([exception 6](#4-the-exceptions)).

Nothing else is a gradient: no gradient fill, no gradient text, no radial
light behind a thing, no mesh, no sheen across a card. A second would
have to pass the same test as the shimmer: one colour going to clear,
eased, hiding or revealing content.

## 7. Glass

Liquid Glass is the navigation layer and nothing else: header controls,
floating bars, the toast (`navGlass`, `floatingBar`,
`iconControl(.glass)`). Content never sits on it for effect, and glass
never sits on glass: a control inside a bar is a `fill`. Sheets hold
text to read, so every sheet is solid `background`, the system's.

- **Glass is clear**: the system's own, with no tint. All of it was smoked
  with a card's grey for a day, and the owner asked for the clear one
  back. One piece still is (`shade`): the pill over a thread that goes to
  its end. The page does not dim under it, and over a white screenshot
  small clear glass turns white, its arrow with it.
- It takes no hue and no ring. What a bar reports is said by the mark and
  the words inside it.
- **Words over a page stand on glass.** A thread's title is a pill of it,
  beside its two buttons. Where nothing passes under a header (the
  machine panel), its title needs none.
- Text and marks on glass follow the same ladder as everywhere else.

## 8. Controls

Every control is grey. Emphasis is lightness.

| Kind | Fill | Label | When |
|---|---|---|---|
| Primary | `text` | `onPrimary` | The one action a place exists for. |
| Secondary | `fill` | `text` | Every other real choice. |
| Destructive | `fill` | the failed red | It removes something. |
| Plain | none | `textSecondary` | A way out that should not compete. |

- **One primary per place.** A sheet's "Approve", a page's "Save", the
  composer's send, which is Stop while the agent works and nothing is
  written.
- **Pressed** is one step: `fill` to `fillStrong`, clear to `fillQuiet`,
  the light fill down to `textStrong`. A press adds contrast and never a
  hue.
- **Selected, latched, on** is a lighter neutral. A selected row holds
  `fillQuiet`; a chip that is not at its default takes `fillStrong` and
  full-strength text; a latched key takes the light fill. Never a hue
  (the switch is the one exception, [section 4](#4-the-exceptions)).
- **Disabled is a colour, not an opacity.** An action button drops to
  `textFaint` on `fillQuiet`: it recedes, rather than staying the
  lightest thing on the page at half strength. A small control that
  cannot be used (a chip, an icon button) fades as a whole to 40%. That
  fade is the only opacity laid over finished colours, and it is off for
  content that is still read though it cannot be pressed: a step, a
  settled approval, an expired artifact. Those say so in their own greys.
- **Fields** are `raised` capsules with a `textTertiary` or `textFaint`
  placeholder. A field takes no ring when focused; the caret shows where
  input goes.

## 9. The terminal

A terminal is content: programs colour their own output, so its table
holds hues the app uses nowhere else (magenta, cyan). It is cut from the
same cloth all the same, in place of an emulator's stock neon in a black
box: the four signals where the hue is shared, their lightness and chroma
where it is not, and the app's greys for the rest (`TerminalPalette`).

- Background `backdrop`, the whole sheet of it, so the terminal has no
  box of its own. Text and caret `textStrong`. Selection `raised`.

| | Normal | Bright |
|---|---|---|
| Black | `card` | `textFaint` |
| Red | the failed red | 0.77 0.13 23, `#FC918D` |
| Green | the done green | 0.80 0.13 152, `#78D694` |
| Yellow | the user's amber | 0.87 0.10 72, `#FDCA8A` |
| Blue | the agent's blue | 0.79 0.11 250, `#83C0FF` |
| Magenta | 0.74 0.14 330, `#DC89D5` | 0.81 0.12 330, `#EDA4E6` |
| Cyan | 0.78 0.11 205, `#4FCCD9` | 0.85 0.09 205, `#82DFEA` |
| White | `textStrong` | `text` |

- A bright colour is lighter and a little calmer. All sixteen are inside
  sRGB, which is all the emulator's table holds.
- Set the emulator's `nativeBackgroundColor`, never the view's
  `backgroundColor`. The emulator paints its background with its layer
  and clears before it draws; a view background makes UIKit draw an
  opaque bitmap, and the terminal lands on black.

## 10. Code

Code in the reader (a file, a thread's changes, an artifact's text) is
content too, coloured by what each word is (`CodePalette`, decision
[0028](decisions/0028-ios-code-reader.md)). It borrows the terminal's
hues at its bright lightness, a little calmer, because a page of code is
read for minutes. It sits on `background` and is measured there.

| What | Colour | Hex | Lc |
|---|---|---|---|
| Plain code | `textStrong` | `#D1D1D1` | 78 |
| Keyword | 0.79 0.11 330 | `#E3A1DC` | 63 |
| Decorator, directive, doctype | 0.78 0.07 330 | `#D2A8CD` | 62 |
| String | 0.80 0.10 152 | `#8CD19E` | 69 |
| Number, constant | 0.84 0.09 72 | `#EFC189` | 74 |
| Type, attribute, key | 0.82 0.08 205 | `#83D4DD` | 72 |
| Function, tag | 0.80 0.10 250 | `#8CC3FC` | 67 |
| Comment | `textSecondary` | `#B7B7B7` | 63 |
| Line numbers | `textFaint` | `#7D7D7D` | |

- Every colour that is read clears Lc 60. Line numbers are only seen, as
  the faint grey is.
- No span is bold, italic or on a fill. A diff's rows keep their tint
  (section 4) and its file headers are semibold: that is the diff's
  structure, not the code's.
- A diff's code is not coloured by language: its rows already carry
  meaning, and two systems of colour on one line read as noise.

## 11. Adding or changing a colour

Before a new colour, in order:

1. **Is it a signal?** If it does not say whose turn it is or how
   something ended, it is grey. Decoration, branding and emphasis are
   grey.
2. **Is there a tone for it already?** Offline is
   failed. A warning is the user's. A link is text. Use the tone.
3. **Can a mark carry it?** A dot, a glyph or a sign, beside grey words
   that say the same thing.
4. **Is it a new exception** (a hue on a surface, an edge or text)? Then
   it is a decision: it goes in [section 4](#4-the-exceptions) and in the
   decisions folder before it goes in the code.

Changing a value:

- Change it in `Palette.swift` only, in OKLCH. A neutral has zero chroma.
  If the greys are ever to lean warm or cool, that is one line
  (`Color(grey:)`) and a decision, not a tweak on a screen.
- Measure it again. Text keeps its floor on `raised` (97, 76, 61, 46,
  31). A signal keeps Lc 45 on `raised` and stays inside sRGB.
- Look at it. Every screen has a demo scene (`-demoScene decision`,
  `nightly`, `stripe`, `machine-control`, `diff`, `terminal`,
  `settings`; the list is in `ios/App/Sample/DemoAppModel.swift`). Run
  the ones the change touches, and always the failed thread (`nightly`)
  and the pending decision (`stripe`): they carry the most colour.

What to refuse in review:

- `Color(`, `.opacity(`, `.shadow(`, `.blur(`, a gradient or a named
  system colour outside `ios/App/DesignSystem` (sample content apart);
- a component that takes a `Color` where it could take a `Tone`;
- `.foregroundStyle(tone.color)` on words;
- a second primary button in one place;
- a border around a card.

## 12. What this replaced

For the record, and so the old habits are recognised if they come back.

| Before | After |
|---|---|
| `AmbientGlow`: three blurred ellipses (240 to 320 pt wide, blur 60 to 80) in a pair of hues per state, drifting on 15 to 23 s loops behind sign-in, "not allowed" and every thread. | Deleted. The place is `background`. |
| Washes: a state's hue at 12% (24% pressed) under panels, buttons and chips, and the hue at 45% as their outline; a tinted button kind for "attention" and "destructive". | Deleted. Surfaces and buttons are grey; the state is a mark. |
| A coloured ring on the glass status pill and the machine's bars; a radial hue behind the machine's screen, with a coloured ring and shadow. | Glass with no hue. The screen has a hairline; the words under it say whose it is. |
| A title with nothing behind it. | The title on the same clear glass as its buttons ([decision 0034](decisions/0034-ios-thread-as-a-story.md)). |
| Text: one grey (`#F2F2F2`) at 80, 60, 45 and 30%, which measured Lc 71, 45, 28 and 14 on the panel and changed with whatever was behind it. | Five solid greys at Lc 97, 76, 61, 46 and 31. |
| Coloured sentences: errors in red, warnings in amber, "N failed" in red, state words in the state's hue. | Grey words beside a coloured mark. |
| Signals: four pastels at one chroma (0.12) and nearly one lightness (0.72 to 0.80). | Each near its hue's natural lightness, chroma 0.15 to 0.19, inside sRGB. |
| Shadows: one soft layer (black 40%, radius 14; black 50%, radius 24). | Two layers, contact and ambient. |
| The edge fade (`EdgeFade`): the place's colour under each bar, going to clear, first in three linear stops and then in thirteen eased. | Deleted. Content blurs out under the bars in the system's soft scroll edge effect. |
| The terminal: the emulator's stock colours in a black box. | The app's table, on a sheet of its own grey. |
| Opacity as state: a settled approval and an expired artifact faded to 40% or less on top of their own greys (their titles measured Lc 26 and 15 at best). | Greys (Lc 63 and 47). Nothing fades but a small control that cannot be used. |

## 13. Sources

Read on 2026-12-06. What each gave this language is in the second
sentence; the wording here is ours.

Linear:

- [How we redesigned the Linear UI (part II)](https://linear.app/now/how-we-redesigned-the-linear-ui).
  Themes are generated in LCH from three inputs (a base colour, an accent
  and a contrast) rather than set by hand, and the redesign went more
  neutral by limiting chroma. Hence: lightness written perceptually, and
  no chroma in the material.
- [A calmer interface for a product in motion](https://linear.app/now/behind-the-latest-design-refresh).
  Navigation was dimmed so content leads, borders were softened and
  thinned out ("Structure should be felt not seen"), and coloured icon
  plates were removed. Hence: no border on a surface, no tinted plate.
- [A Linear spin on Liquid Glass](https://linear.app/now/linear-liquid-glass).
  Glass taken with discipline, for a tool people work in for hours.
  Hence: glass with no hue, on the navigation layer only.
- [Why is quality so rare?](https://linear.app/now/why-is-quality-so-rare)
  Quality is deliberate attention, not a later pass.
- Linear's shipped dark tokens, as extracted by a third party
  ([tastekit.dev](https://tastekit.dev/apps/linear/app/DESIGN.md)): a
  ladder of near-black surfaces, solid text greys, status hues only as a
  leading dot. Our blue is within a hair of theirs, oklch(0.71 0.15 250).

Vercel:

- [Web Interface Guidelines](https://vercel.com/design/guidelines).
  Shadows in at least two layers (ambient and direct), APCA preferred
  over WCAG 2, interaction states raise contrast, colour never the only
  cue. Hence: the two-layer shadow, the floors, pressed as one step.
- [Design](https://vercel.com/design) and
  [Geist colours](https://vercel.com/geist/colors). Design in monochrome
  and spend colour only on state, action or data; decorative gradients
  and glows are rejected outright; every step of a scale has one job.
  Hence: rule 2, rule 3, and a role for every token.

Scales and contrast:

- [Radix Colors: understanding the scale](https://www.radix-ui.com/colors/docs/palette-composition/understanding-the-scale).
  Twelve steps with a fixed job each, and text steps guaranteed an APCA
  level. Hence: tokens named for a job, with a floor.
- [Primer: colour usage](https://www.primer.style/product/getting-started/foundations/color-usage/).
  Functional tokens by role (accent, success, attention, danger). Hence:
  `Tone`.
- [APCA in a nutshell](https://git.apcacontrast.com/documentation/APCA_in_a_Nutshell).
  The Lc levels and what each is for. Hence: the text ladder.
- [Stripe: designing accessible colour systems](https://stripe.com/blog/accessible-color-systems).
  A perceptually uniform space, so hues carry the same visual weight.

Dark interfaces and depth:

- Apple's Human Interface Guidelines:
  [colour](https://developer.apple.com/design/human-interface-guidelines/foundations/color),
  [materials](https://developer.apple.com/design/human-interface-guidelines/ios/visual-design/materials),
  [dark mode](https://developer.apple.com/design/human-interface-guidelines/foundations/dark-mode).
  Liquid Glass has no colour of its own and belongs to navigation, not
  content; colour on it is spent sparingly, on status and the primary
  action; elevated surfaces are lighter. Hence: section 7, and nearer is
  lighter.
- [Superhuman: how to design delightful dark themes](https://blog.superhuman.com/how-to-design-delightful-dark-themes/)
  and [Material's dark theme](https://design.google/library/material-design-dark-theme).
  Distant surfaces are darker, elevation is lightness because shadows
  barely read on dark, and large blocks of bright colour are cut back.
- [Jakub Krehel: details that make interfaces feel better](https://jakub.kr/writing/details-that-make-interfaces-feel-better),
  [Sean Geng: elevation in dark mode](https://seangeng.com/writing/dark-mode-elevation),
  [Daniel Mbazu: rings in shadows](https://www.mbazu.com/rings-in-shadows),
  [Aron: interface surfaces](https://aron.tw/en/blog/interface-craft-surfaces).
  One light source, stacked shadows, a faint white line on imagery,
  lightness before anything else on dark. Hence: section 5.

Gradients:

- [Easing gradients](https://larsenwork.com/easing-gradients) and
  [Easing linear gradients](https://css-tricks.com/easing-linear-gradients).
  A linear ramp shows a hard edge where it starts and ends; ease it with
  many stops. Hence: the thirteen stops.
- [Josh Comeau: make beautiful gradients](https://www.joshwcomeau.com/css/make-beautiful-gradients/).
  Why a ramp between two colours goes grey in the middle. We avoid the
  problem: both of ours are one colour going to clear.

State:

- [Adobe Spectrum: status light](https://spectrum.adobe.com/page/status-light/)
  and [Zerone's product design language](https://zeronesecurity.com/design/product).
  A status is a dot with a label; the label does not take the dot's
  colour; no row wash and no filled chip. Hence: colour a mark, never a
  sentence.

Notion and Cursor:

- Notion's interface is monochrome and colour appears almost only where
  the user put it; in dark mode a coloured tag sits on a solid dark tint,
  not a bright wash. (No first-party write-up was found; this is from the
  product and from third-party extractions of its palette.) Hence: the
  diff rows.
- Cursor's dark palette is a true neutral with muted semantic colours
  (third-party extraction of its theme). Ryo Lu, its head of design, on
  building with AI: define the foundations yourself (colour, type,
  spacing), then let the components compose
  ([talk](https://github.com/leemjm92/aie-singapore-2026/blob/main/transcripts/day_1/19_ryo_lu_cursor.md),
  [interview](https://jacksondahl.com/dialectic/ryo-lu),
  [making things true](https://ryo.lu/journal/making-things-true)).
  Hence: one file of tokens, and screens that cannot write a hue.

What generated interfaces look like, and why:

- [Designing without slop](https://ulric.studio/insights/designing-without-slop),
  [Designed, not generated](https://stevensmith.dev/writing/designed-not-generated),
  [Removed a glow, kept the purple](https://ignyte.me/blog/removed-a-glow-kept-the-purple/),
  [Improving frontend design through skills](https://claude.com/blog/improving-frontend-design-through-skills).
  The tells: blurred glows with no light source, gradient washes as
  decoration, fluffy shadows on every side, several accents with no rule,
  a glyph on a tinted circle. Section 11 is that list, found in this app.
