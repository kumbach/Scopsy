# Scopsy

Scopsy is a desktop app that controls ZWO Seestar smart telescopes from a computer on the same network. It helps you find targets, plan a night, watch the telescope work, and look back at what it captured.

- Explore the whole sky for any date and time, with constellations and almost 95,000 deep-sky objects
- See whether an object fits in the image, with the frame of your telescope and the object at its real size
- Plan a night by dragging targets onto a chart, and let the telescope work through it, or send the plan to the Seestar app with a QR code
- Run your own scripts on the computer when a plan completes, for example to copy the single exposures from the telescope to your hard drive and then shut the telescope down
- Watch the live image, and see from the trend of the stars and the brightness when clouds or poor focus creep in
- Go to targets, focus, move the mount, level the tripod and do a polar alignment
- Browse, download and clean up the images on the telescope
- Use your phone beside the telescope, with a page served by Scopsy: see the live image, start a plan, and control the telescope
- Use the red theme to protect your night vision

![The Sky tab](docs/sky.png)

Scopsy runs on Windows. It is developed with a Seestar S50 Pro; other models have not been tried.

Its focus is on capturing deep space objects, such as galaxies, nebulae and star clusters. It only works with the Tele camera at this time. The Moon, planets, comets and mosaics are not supported at this time.

## In development

**Scopsy is currently in development.** Expect bugs and changes, and stay near your telescope while you use it.

I am not looking for contributors at this time, but feel free to submit suggestions for improvement, and to report problems, as [issues](https://github.com/kumbach/Scopsy/issues).

## Download

Get the latest version from the [releases page](https://github.com/kumbach/Scopsy/releases). Extract the zip and run `scopsy.exe`.

Telescopes with firmware 7.18 or later also need a signing key, which is not included. See [Getting started](https://github.com/kumbach/Scopsy/wiki/Getting-Started#add-the-signing-key).

## User guide

See the [Scopsy User Guide](https://github.com/kumbach/Scopsy/wiki) for how to get started, what each screen does and troubleshooting.

To build Scopsy yourself, or try it with a simulated telescope, see [Development](docs/development.md).

## AI disclosure

Like its companion [Fitsy](https://github.com/kumbach/fitsy), Scopsy is written in Rust with assistance from Claude AI.

## License

Copyright (c) 2026 Kevin Umbach

Scopsy is free software, licensed under the [GNU General Public License v3.0](LICENSE) only. It comes with no warranty.

It builds on the work of others:

- The control library is derived from [seestarpy](https://github.com/astronomyk/seestarpy) by Kieran Leschinski (GPL-3.0).
- The objects come from [Stellarium](https://github.com/Stellarium/stellarium) (GPL-2.0-or-later), and the stars and constellations from [d3-celestial](https://github.com/ofrohn/d3-celestial) ([BSD](licenses/d3-celestial.txt)).
- The weather comes from [Open-Meteo](https://open-meteo.com/) (CC BY 4.0).

**Help / About** in the app, and [acknowledgements.txt](licenses/acknowledgements.txt), list everything with its license.

Scopsy is not affiliated with ZWO.
