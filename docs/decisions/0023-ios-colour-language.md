# 0023 The iOS app's colour: grey is the material, hue is a signal, nothing glows

Date: 2026-12-06. Status: provisional (the agent that redid the colour).
The owner asked for the app's colour and gradients to be redone as a
design language, because they read as generated. This is what was
decided and why. How to work inside it is
[`docs/ios-colour.md`](../ios-colour.md); the numbers are in
`ios/App/DesignSystem/Palette.swift`.

## What was seen first

In the app, a state was said five ways at once, and none of them was
measured:

- a blurred glow in the state's hues drifted behind sign-in and every
  thread (`AmbientGlow`);
- cards, panels, buttons and chips took a wash of the hue at 12% and an
  outline of it at 45%;
- the glass status pill and the machine's bars took a coloured ring, and
  the machine's screen a radial hue, a ring and a coloured shadow;
- errors, warnings and state words were set in the hue;
- and the dot, which was the only one of the five that was needed.

Under that, text was one grey at four opacities, which measured APCA
Lc 71, 45, 28 and 14 on the panel (the floor for a placeholder is 30) and
changed with whatever was behind it. The four hues were pastels at one
chroma and nearly one lightness. Shadows were one soft layer. The
terminal showed an emulator's stock colours in a black box.

In the teams the owner named, and the people who write about this work
well (the list and links are in section 12 of the document):

- The material is neutral. Linear generates its themes in LCH from three
  inputs and went more neutral by limiting chroma; Vercel designs in
  monochrome; Notion and Cursor are near-monochrome.
- Colour is spent on state, action or data, and paired with a cue that is
  not colour. A status is a dot with a label, and the label stays grey.
- On dark, depth is a ladder of lightness. Borders are few and felt
  rather than seen. Shadows have one light source and at least two
  layers, or are absent.
- Decorative gradients, glows and tinted plates are named, by people who
  review generated interfaces for a living, as the marks of one.
- Contrast is measured, with APCA, and each step of a scale has one job.

## The decision

1. **Grey is the material.** Four places and five text greys, all solid,
   all with zero chroma, written as OKLCH lightness. Nearer is lighter. A
   place is told from the one behind it by lightness alone: no border, no
   shadow, no tint.
2. **Hue is a signal.** Four hues, one per tone (the agent's, the user's,
   done, failed). A hue goes on a mark (a dot, a glyph, a sign) and
   never on a surface, an outline or a sentence. The words beside the
   mark are grey and say the same thing.
3. **Nothing glows.** Depth is lightness. Only what floats casts a
   shadow: two layers, black, straight down. The app has two gradients
   and both are masks (the edge fade and the "Thinking" shimmer), one
   colour going to clear along an eased ramp.
4. **Screens cannot write a hue.** The four are private to the palette
   file; a screen reaches one through `Tone`, and components take a
   `Tone`, not a `Color`. Every colour on screen therefore has a reason
   that can be read in the code.
5. **The exceptions are a closed list of four:** the focus ring on the
   machine's screen while the user controls it; a diff's rows (solid dark
   tints); the label of a destructive action; a switch that is on. The
   last two follow the system. A fifth is a decision, not a screen's
   choice.
6. **Contrast is part of the token.** Each text grey is cut to an APCA
   floor on the lightest place text sits on (97, 76, 61, 46, 31), and
   each signal clears Lc 45 there and stays inside sRGB.
7. **Emphasis is lightness.** There is no accent colour. The one primary
   action of a place is the light fill; everything else is a quiet fill.
   Disabled is a colour, not an opacity.
8. **Glass is clear.** Liquid Glass stays the navigation layer only
   (decision 0022), takes no hue and no ring; a sheet's glass takes a
   neutral tint so it can be read on.
   *Amended 2026-12-16:* sheets are solid, and one small pill is tinted
   (decision [0034](0034-ios-thread-as-a-story.md)).
9. **Content is not the app's colour.** The terminal has its own table,
   cut from the same signals and greys, on the backdrop; the machine's
   screen and artifacts are framed with a hairline and left alone.

## What was given up

- **The glow.** It was the app's one flourish, and sign-in is now plain
  type on a flat panel. A brand moment there, if the owner wants one,
  should be the mark and not a light effect.
- **Coloured actions.** "Approve" and "Take control" were amber. The
  primary action is now the light fill wherever it is, and amber is only
  the mark that says the decision is the user's.
- **A tinted neutral.** Some of the sources hold that a neutral leaning
  slightly warm or cool reads as more designed than a pure one, and
  Linear moved towards warm in 2026. Zero chroma was chosen because the
  brand is monochrome and the only chroma on screen is then a signal. It
  is one line to change (`Color(grey:)`).
- **Variety.** Every screen is now the same greys. That is the point, and
  it puts the weight on type, spacing and motion, which this decision
  does not touch.

## What was not done

- Dark only, as before (decision 0022). A light theme would keep the
  rules and need its own numbers.
- Increase Contrast and Reduce Transparency are not handled specially,
  and were not before.
- Checked in the simulator (iPhone 17 Pro, iOS 26.5), not on a phone. The
  values are inside sRGB, so a P3 display should show the same colours,
  but glass and near-black greys should be looked at on a device.

## How it was checked

- Every demo scene was shot before and after, and each screen compared:
  sign-in, not allowed, new thread, a running thread, a pending decision
  and its sheet, a finished thread, a failed thread, a stopped thread,
  the thread list, the machine watched and controlled, the terminal, the
  workspace and its diff, each artifact viewer, the model sheet, and the
  settings pages.
- A search of `ios/App` finds no colour, gradient, shadow or blur written
  outside `DesignSystem`, sample content apart.
- The app builds with no warnings of its own, and the 35 tests of the
  `NanodeAppTests` scheme pass.
