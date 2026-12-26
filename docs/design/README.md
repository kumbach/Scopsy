# Interface redesign

Tonight is built, as the tab **Plan** (`src/tonight.rs`, `src/night.rs`); the other three are not.
`screens.png` shows all four screens. The `.html` files are the mockup sources: read them for exact colours,
sizes and wording, but build in egui. They need the design tool to display.

The user asked for: a night planner, a chart of tonight's altitudes, and use beside
the scope, at a desk and unattended. Style: Fitsy's family, more polished.

1. **Tonight** (build first): target list, altitude chart with twilight, Moon and a
   minimum-altitude band, timeline of planned blocks, plan table, start button.
2. **Live view**: current layout tidied, progress first on the right.
3. **At the scope**: red on black, large buttons; level, polar align, focus, move.
4. **Overnight**: large progress, what happened, alarms.

## Decided by the user, 23 December 2026
- The minimum altitude starts at 20 degrees and can be changed on the screen.
- Red mode covers **every** screen, not only At the scope. Not built yet. The whole
  app can be recoloured at the end of a frame with `epaint::shape_transform`, so
  screens need no colours of their own for it.
- Overnight is a separate screen.

## Notes on plans
- `Seestar::set_view_plan` sends a plan **and starts it**. Untested on a real
  telescope, as is everything below; it comes from seestarpy's documentation.
- `start_min` counts from midnight on the telescope's clock, so the app sets that
  clock first. Times past midnight are above 1440. A start in the past begins at once.
- A plan can carry an exposure per target (firmware 9 or later), but not the gain:
  the app sets that before it sends the plan.
- STOP ends the plan before the view, or the next target could still start.
- `Plan::refocus` and `Plan::park_at_end` need firmware 9 or later.
- `cargo run -p seestar --example simulator -- --fast` runs a plan minute per second.
- Numbers, log entries and the nebula in the mockups are invented. The altitude
  curves are real, for 23 December 2026 at 53.5 N, 113.5 W.
