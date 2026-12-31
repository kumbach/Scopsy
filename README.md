# Scopsy

A desktop app for controlling ZWO Seestar telescopes from a computer on the
same network. Written in Rust with egui, as a companion to
[Fitsy](https://github.com/kumbach/fitsy).

![Live view, connected to the simulator](docs/live_view.png)

**Scopsy is currently in development.** Expect bugs and changes, and stay near your telescope while you use it.

I am not looking for contributors at this time, but feel free to submit suggestions for improvement, and to report
problems, as [issues](https://github.com/kumbach/Scopsy/issues).

## Run

Download the zip for Windows from [Releases](https://github.com/kumbach/Scopsy/releases), extract it anywhere and
start `scopsy.exe`. Windows may warn about it the first time, because it is not signed.

Or build it from source with [Rust](https://rustup.rs):

```
cargo run --release
```

Each start begins with a reminder that this is a test version, to stay near the telescope, and where to report issues.

1. Firmware 7.18 and later needs a signing key file, which is not included. See
   [seestarpy's guide](https://seestarpy.readthedocs.io/en/latest/info/authentication.html),
   then save it as `seestar.pem` in the folder `AppData\Local\scopsy` in your home folder. A key next
   to the exe also works.
2. Check the connection without moving anything:
   `cargo run --release -p seestar --example seestar -- probe`
   (this one looks for `seestar.pem` in the current directory)
3. Choose **☰ / Seestar / Connect...** and pick your telescope, or type its
   address, and press **Connect**. Switch on **☰ / Seestar / Auto-connect to last scope** to
   connect to the same telescope whenever Scopsy starts. It is found by its serial number, so its
   address may change.

To try it indoors, run `cargo run --release -p seestar --example simulator` in
another terminal and connect to `127.0.0.1`.

## Find a target

**Goto Target** and **Add a target** in **Plan** search as you type, by designation
(`M 42`, `NGC 7000`, `Sh2-155`) or by name (`Orion Nebula`). Choose one from the list, or
press Enter if there is only one it can be. That also sets the filter that is usually best:
**LP** for emission and planetary nebulae and supernova remnants, **IR-cut** for the rest.

The target is named after both, such as `M 31 - Andromeda Galaxy`. The telescope
uses that name for the folder of its images.

This works without the internet. The almost 95,000 objects are in `catalog.sqlite`, which
has to be in the same folder as `scopsy.exe`: the build puts it there, and if you move the
exe, move both. Stars, planets and comets are not in it. For those, type RA and Dec in
**Goto Target**, or in **Plan** add any target, then right-click it to edit its name and
position.

## Plan a night

**Plan** shows how high your targets get between sunset and sunrise. Add targets,
drag them onto the chart, adjust the blocks underneath, and press **Start this
plan**. The telescope then works through the plan by itself, even if the app closes.
It has its own copy: changes that you make while it runs, also to **Park when finished**, only
count when you start the plan again.
The telescope uses one exposure for the whole plan: choose
the same one for every target, or Scopsy asks whether to use the first one for all.
Right-click a target to edit its name, position and notes, or to remove it.
**New Plan** starts another one; earlier plans stay in the **Select Plan** list.
The pencil renames the current one.

## See the whole sky

**Sky** shows the sky above your site as a dome: the zenith in the middle, the horizon at the edge,
north up and east on the left, as when you lie on your back and look up. It has only what is above
the horizon at the time of the slider below it, which covers the same hours as the chart in **Plan**.
Until you move the slider it follows the clock, or by day shows the start of the darkness; the clock beside the time goes back to that. The arrows
beside the date at the top right show the night before or after at the same hour, and the date itself opens a calendar.

Turn the mouse wheel to zoom in on what is under the pointer, up to 16 times, which spreads crowded parts and makes
room for more labels. Turn it back for the whole sky. Drag the sky to see another part.
The magnifying glass at the top left finds any object of the catalog and brings it into view, also a faint one or one of
a type that is hidden. If it is not up at the time shown, the slider goes to when it is highest.
Double-click the name of a constellation to see all of it that is above the horizon. The arrow around a star at the top left, or a
double-click on empty sky, shows the whole sky again.

The constellations have their lines, names and stars down to magnitude 5; a checkbox hides them, and the slider beside it fades them, from 100% down to invisible at 0%.

The panel on the left chooses the types of objects, with how many of them are up, and the faintest
magnitude. Objects without a magnitude, mostly nebulae, are shown if they have a name or are large;
fainter magnitudes bring smaller ones too. The blue band is lower than the minimum altitude of **Plan**. Point at an object to see its name,
type, magnitude, size and place in the sky. Click it for **Object Details** at the bottom left, with its
coordinates, best filter, when it is highest and how high it is through the night. The line in that chart is the
time of the slider, and the dashed one is the Moon. A click on empty sky clears it.

The buttons below the details, and a right-click on an object, have:

- **View on Web...** opens pictures of it on astroimg.com in the browser. For another service, change **Object Web View URL** in
  **☰ / Preferences...**; `%ID%` in it becomes the designation of the object.
- **Goto** opens **Goto Target** with the object and its best filter filled in, to check or change before the telescope goes there. It must be above the horizon now, whatever time is shown.
- **Add to Plan** adds it to **My targets** and to the current plan: at the time of the slider, also if it has passed, or after what is
  planned there already, for an hour or until the next target. If the slider follows the time, or is at the present, it gets the next free
  time while it is dark and the object is high enough. An
  object can be added more than once. The plan is always for tonight, so from another date an object keeps only its hour. Change it in **Plan**.

Below the slider is the plan, with the same hours. As in **Plan**, drag a block to move it, drag its edges to change its times,
and right-click it to take it out. Click it to see the object in **Object Details**. On another date the plan is at the same hours.

## Review your stacks

**Observations** lists every stack that ran while Scopsy was connected, the newest first, with
its frames, exposure and filter, and the trend of star size, star count and luminance. Each is a
JSON file in `Stacks` in the app's folder. **view subs** beside the
number of frames opens the single exposures of its target in **Captures**. The pencil at the
bottom left of a stack edits a short note about it: Enter or a click elsewhere keeps it, Esc does not. **✖** deletes this summary of a stack, after
asking; the images on the telescope are kept. A stack is added when it completes or is stopped.

The log is also written to `logs/scopsy.log` in the app's folder. When it reaches 5 MB it is renamed
to `scopsy.1.log` and a new one is started; the last five are kept.

## Watching from a phone

Switch on **☰ / Preferences... / Let phones on this network watch and move the
mount**, open the address
shown there in the phone's browser, and enter the PIN (123456 unless you change it). The ☰ menu of the page has:

- **Live** shows the latest preview image with the target, the exposure, the filter, the frames
  and the integration time on it, and below it the trend. While the camera is off it has a button that turns it on.
- **Status** shows the readings, the details (also exposure, filter and gain) and the log. An arrow
  beside the scope and sensor temperatures tells that they went up or down in the last 5 minutes.
- **Mount** has the same controls as the window of the mount. Hold an arrow to move: the
  telescope stops within about a second after you let go, or if the phone loses the network.
- **Alignment** has two tabs. **Level** is a bubble level for adjusting the tripod, read every second. On **Alignment**, in EQ mode,
  **Polar align** moves the telescope to measure three points in the sky, and shows at the top how far to turn
  the tripod (azimuth, clockwise as seen from above) and to raise or lower it (altitude), or - without a result. It then measures again and again in place, without
  moving the arm, while you adjust the tripod. The page is updated every second, but a new error comes only
  when the telescope has finished a measurement. **Done** accepts the error and **Cancel** gives up; both end the
  alignment. **Re-measure** goes on with measuring in place later.
  The window has the same under **Device Management > Alignment**, as **Leveling** and **Polar**. Closing
  the **Polar** dialog cancels an alignment that is running.
- **Device** has **Dew Heater**, which switches between on and off, and **Volume** and **Indicator**,
  which go through their levels with every tap, also while the telescope is busy. **Restart** and **Power off** ask first,
  because they end whatever the telescope is doing. It can only be switched on again by hand.
- **Observations** lists the stacks that have ended. It is updated when you open it.

**Stop**, at the top of every page, does the same as **STOP** in the window, without asking. Anyone
with the PIN, or on your network if you switch the PIN off, can do all of this, also move the telescope and switch it off.

- The computer has to stay on, with Scopsy running. Windows may ask to let Scopsy through
  its firewall the first time: allow it on private networks.
- The page is plain HTTP on port 8480. Use it on your own network, and do not forward the
  port to the internet.
- The PIN has 2 to 6 digits. Changing it signs out every phone. Without **Ask for a PIN** the
  page opens for anyone on your network.

## Good to know

- The trend below the image in **Live View** shows how the size and number of the stars and the
  luminance develop during a stack, in percent of change since its start. After a stack it
  stays until the next one, or until you disconnect. They are measured
  in a single exposure every 2 minutes, or as often as **☰ / Preferences...** says, which
  can also switch it off. Scopsy takes the newest file that the telescope has saved, about
  16 MB over Wi-Fi, so the telescope must be set to save every frame. Luminance is the mean of all
  pixels: it rises with moonlight, dawn or lit clouds. The star size is the half-flux diameter in
  pixels of the sensor. Growing stars mean that focus, tracking or the air got worse.
  The star count is the number of stars that stand out from the noise in that exposure: it
  drops with clouds, haze, dew or worse focus. Stacks from before it was added do not have it.
- **STOP** ends a plan, slewing, focusing, alignment and stacking. Whether the firmware
  lets it interrupt opening or parking the arm is not known.
- Moving and focusing are locked while stacking. Stop stacking first.
- **AF** on the image in **Live View** focuses automatically. **MF** opens a small window with
  the focus position and buttons to change it; it can stay open while you use the rest.
  The telescope button below them opens such a window with the controls of the mount.
- The arrow and star below the name of the target select another one to go to. With **Continuous capture**
  ticked there, the capture described below starts when the telescope has arrived.
- The lowest button on the image opens **Capture**: exposure and **Start stacking**. It has
  a red border while the telescope is stacking; press it then to stop. **Continuous capture**
  there saves every exposure, also those that would be rejected, but stacks none of them, so stack them
  afterwards. The telescope keeps the setting and shares it with the phone app. It may apply to plans too:
  to switch it off, start a capture without it.
  Enter a number of **Frames** to end it after that many; the integration time they add up to is shown beside it.
  Scopsy ends it, so it has to stay open and connected. One or two more frames may be saved with short exposures.
- **☰ / Tele Camera / Save image...** saves the last image, also after the camera is off.
- While the camera is off, the button in the middle of the view turns it on. **☰ / Tele Camera** turns it on
  and off too, but not off while the telescope is stacking or busy.
- A direction button moves the telescope for up to a second after release.
- **☰ / Preferences...** sets how stacked images reach the live preview: **JPG** is
  quick and already stretched, **FIT (raw)** is unstretched 16-bit data, but about 50 MB an
  image. The telescope keeps this setting, and shares it with the phone app.
- While stacking, the live preview is updated when a frame has been added, so not after a dropped one.
- Slewing within 20 degrees of the Sun asks for confirmation. The direction
  buttons do not check.
- Closing the app or losing Wi-Fi does not stop a running stack.
- **☰ / Theme** colours the whole window **Red** or **Green**, to keep your eyes used to the dark.
  Things that differ only in colour, such as the lines of the trend, then look alike.
- **☰ / Device Management** has the dew heater, the volume, the brightness of the
  indicator light, and **Set Clock**. The telescope keeps the volume and the brightness.
- **Stealth**, beside **Dew heater** in **Live View**, turns off the volume and the indicator
  light. Switching it off sets both to low, whatever they were before.
- The window has no title bar: its buttons are in the menu bar.
  Drag the free part of the menu bar to move the window, and double-click it to maximize.
- **☰ / Seestar / Restart...** restarts the telescope's computer, after asking. It ends whatever
  is running. Give the telescope a minute afterwards before starting a plan.
- The outside temperature and dew point in **Live View** come from
  [Open-Meteo](https://open-meteo.com/) (CC BY 4.0), so they need the internet. It is sent
  the coordinates of your observing site, rounded to about a kilometre.
- **Captures** shows the folders on the telescope as a tree, and thumbnails of the images in them, oldest first. Only
  the thumbnails in sight are fetched, a few at a time. Double-click one for the full size: the wheel
  zooms, dragging moves the image, a double-click fits it, the two buttons fit it or fill the view as in **Live View**, the arrow keys step to the next, Space
  selects it, R (reject) selects it and K (keep) unselects it and both go on to the next, and Esc goes back. A bar at the edge of the view marks the first image (**Beginning**) and the last (**End**). Tick images to download them, or to delete them from the
  telescope for good. To tick several at once, highlight them with a click, Ctrl or Shift, and press Space
  or click the box of one of them. The arrow keys move the highlight, and extend it
  with Shift. Page Up and Page Down scroll the thumbnails by a page, Ctrl+Home and Ctrl+End go to
  the first and the last, and the highlight moves along.
- Right-click a folder in the list of **Captures** to open it in Windows Explorer. **All folders**
  and the groups open the telescope's shared folder, `\\<its address>\EMMC Images`.
- While the telescope is plugged into a computer with USB, its images are a drive on that computer, and
  **Captures** cannot show them. Eject the drive and unplug the cable, then press the refresh button.
- Downloads skip files you already have, so an interrupted one can be resumed.
- Only the weather uses the internet. Everything else works without it.
- Everything is kept in the app's folder, `AppData\Local\scopsy` in your home folder (type
  `%LOCALAPPDATA%\scopsy` in Windows Explorer). Earlier versions used `Scopsy` in your home folder,
  which is moved at the first start. It has `settings.json` (close Scopsy before editing it),
  `My Targets.json`, and in `plans` one `.json` file for each plan, named after it.

## Layout

- `src/`: the app
- `seestar/`: the control library, usable by itself ([README](seestar/README.md))

## Licence

Scopsy is free software under the GNU General Public License, version 3 only
([LICENSE](LICENSE)), because the library is derived from
[seestarpy](https://github.com/astronomyk/seestarpy) by Kieran Leschinski.

`catalog.sqlite` is made from the deep-sky catalogue of
[Stellarium](https://github.com/Stellarium/stellarium) (version 3.23, commit 630fa82,
GPL-2.0-or-later) by `examples/catalog.rs`, which adds the best filter and sorts the types. The stars and
constellations in it are from [d3-celestial](https://github.com/ofrohn/d3-celestial) (commit 7e720a3,
[BSD](licenses/d3-celestial.txt)).
**Help > About** lists these, the libraries and the fonts with their licences. The list is
[licenses/acknowledgements.txt](licenses/acknowledgements.txt), made by `cargo run --example acknowledgements`; run it
after changing the dependencies.

Not affiliated with ZWO.
