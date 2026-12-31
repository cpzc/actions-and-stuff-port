# Build the mod from your own .mcpack

You need your own copy of **Actions & Stuff** as an `.mcpack` file. Nothing else.

## The easy way: the build page

1. Open the build page and drop in your `.mcpack`. It is checked straight away: a tested version gets a green tick, another Actions & Stuff version an "untested" warning, and anything else is refused.
2. Choose the Horizon version (the recommended one is preselected) and the pack style (Full is the default). Switch on **Java resource pack** too if you want A&S's item icons, or its icons and textures, in Java's own menus and world. Then click **Build**.
3. Wait a few minutes and click **Download**. **Download all** gets the mod and the resource pack in one zip. Then [install it](#install-it-in-the-horizon-launcher).

The page does all the work in your browser. Your pack is never uploaded: it stays on your computer. Use a desktop browser (Chrome, Edge, Firefox or Helium) with about 2 GB of free memory.

| Pack style | What it is |
| --- | --- |
| Full | The full Actions & Stuff look (recommended) |
| Vanilla | Vanilla textures, with A&S animations and effects |
| Custom | Works alongside other texture packs |

What the resource pack changes is listed in [RESOURCE_PACK.md](RESOURCE_PACK.md).

## Install it in the Horizon launcher

1. **Set the Horizon version.** Your instance must use the version you built for. In the launcher, open **Versions**, find it (for example **Dec 31 update**) and press **Install**. Then open your instance, press the pencil button and go to **Installation**. Choose **Nightly** and pick the same version under **Engine version**. The code below it, such as `b7fad5b`, is the last part of the version name on the build page. Press **Save**. Don't leave it on **Latest**: it moves to each new version, and the mod won't match any more.

   ![Instance settings in the launcher, with an update picked under Engine version (the picture shows an older one, Dec 24)](images/install-version.jpg)
2. **Add the `.hmod`.** On your instance's page, press the folder button. Put the `.hmod` in the `horizon-native-mods` folder, not `horizon-mods`. If the folder isn't there, make it.

   ![The folder button on an instance's page](images/install-folder.jpg)
3. **Switch the mod on.** Under **Installed mods**, turn on **actions_and_stuff**. If it isn't in the list, click another instance and then yours again.

   ![The mod's switch under Installed mods](images/install-switch.jpg)
4. **Allow native mods** when the launcher asks, if you trust this project. A native mod is code that runs with your rights, like any program you install. The first time, the launcher also downloads a compiler of about 500 MB.

   ![The launcher's question: Allow native mods?](images/install-allow.jpg)
5. **Add the resource pack** (optional). Open the **Resource packs** tab, press **Add pack…**, choose the zip and turn its switch on. You can also put the zip in the instance's `resourcepacks` folder and turn it on in the game's options.

   ![The resource pack, switched on in the Resource packs tab](images/install-pack.jpg)
6. **Press Play and wait.** The launcher compiles the mod before the first start. This can take 15 minutes or more on a slow or busy PC. Leave the launcher open and let it finish.

## If something goes wrong

The page says what stopped the build, and **Details** has the full log.

| What you see | What to do |
| --- | --- |
| **subpack 'SPx' is not in this pack** | Your version of A&S has different pack styles. The message lists the ones it has. |
| **This isn't Actions & Stuff** | Check that you dropped in the Actions & Stuff `.mcpack` and not another pack. |
| **This copy of Actions & Stuff is incomplete** | Your download is missing files. Download the full pack again. |
| **not tested with this port** | It still builds, but this A&S version hasn't been tried with the port, so some things may look wrong. |
| The game starts, but nothing looks different | The mod isn't loaded. Check that the `.hmod` is in `horizon-native-mods`, that it is switched on under **Installed mods**, and that you allowed native mods. |
| The mod isn't under **Installed mods** | It is probably in `horizon-mods`, where it is ignored with no warning. Move it to `horizon-native-mods`. |
| The launcher says the mod is for another version, or it won't compile | Set the instance to the version you built for, or build the mod again for the version you play. |
| The first start looks stuck | It is most likely still compiling. Give it at least 15 minutes. |
| The page stops responding or the tab crashes | Close other tabs to free memory, then try again. |

## Other ways to build

### On GitHub, from a private copy

Use this if you'd rather GitHub did the work. Keep your copy **private**, because a public repository's releases can be downloaded by anyone. The build stops on its own if your copy is public.

1. Click **Use this template → Create a new repository** and choose **Private**.
2. In your copy, go to **Releases → Draft a new release**, type a tag such as `my-build`, drag in your `.mcpack` and click **Publish release**.
3. After about 5 minutes, the release has an `.hmod` you can download. To build another version, go to **Actions → Build mod from my .mcpack → Run workflow**.

### On your own computer

With Python 3 and Pillow installed:

```sh
python -I tools/build_from_mcpack.py "path/to/Actions-and-Stuff.mcpack"
```

The mod is written to `dist/`. Add `--subpack SP1` to pick another version.

## For the repository owner: publishing the build page

The page is in [`site/`](../site) and `.github/workflows/pages.yml` publishes it on GitHub Pages. It contains only the build tools and the mod's source code, never any pack content.

1. GitHub Pages is free only for **public** repositories, so a copy of this repository needs to be public too.
2. Go to **Settings → Pages** and set **Source** to **GitHub Actions**.
3. Push to `main`, or run **Actions → Publish the build page → Run workflow**. The page's address is shown on the run, usually `https://<your-name>.github.io/<repository>/`.
