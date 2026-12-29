# Icons

An item's icon is an **id**: a string. What picture the id stands for depends on the form of the file.

- In the [compact form](compact.md) the id is looked up in the icon collections built into the FossFLOW library when the file is opened, and the picture comes from there.
- In the [full form](format.md#an-icon) the id is looked up in the file's own `icons` array, and nowhere else. An icon that is not in the file does not exist, and an item that names it stops the file loading.

## Where the built-in icons come from

The library takes its icons from one npm package, `@isoflow/isopacks`, published from <https://github.com/markmanx/isopacks>. The FossFLOW lock file at commit `fe54c3baa3627b6b921d8787d8a819acf19e58cd` resolves version 0.0.10 of it, published on 9 October 2023. The library's `src/examples/initialData.ts` loads five collections from it, and the compact transform looks an id up among all five:

| Collection id | Icons in 0.0.10 | `isIsometric` | Ids |
|---|---|---|---|
| `isoflow` | 37 | `true` | Plain words, listed below |
| `aws` | 320 | `false` | Begin `aws-`, but for one |
| `azure` | 448 | `false` | Begin `azure-`, but for two |
| `gcp` | 217 | `false` | Begin `gcp-`, but for one |
| `kubernetes` | 40 | `false` | Begin `k8s-`, but for one |

That is 1,062 ids, all different, counted from the installed package on 29 December 2026.

**How an id is formed.** In that package's source, an icon's id is the name of its SVG file without the extension, and its `name` is the same string (`src/utils/processCollections.ts`; the repository's README says "the `id` of an Isopack icon should be the same as the icon's SVG filename"). An id is used bare. Nothing is put in front of it: not the collection's id, and not `isoflow__`. Ids are compared exactly, so capitals matter.

One file in the FossFLOW repository does show ids with an `isoflow__` prefix: `packages/fossflow-app/src/paymentFlowExample.json`. No source file under `packages/` or `e2e-tests/` at the commit read refers to it by name. It writes them under a key `type` on each item, with a `position` on the item and a top-level `connectors`, none of which the [schema](format.md) has; its `views` is empty. Passed through the library's schema it is accepted, because unknown keys are dropped, and what is left is 20 items placed nowhere. No id in the icon package has that prefix. Do not copy its shape.

## The `isoflow` collection

Its 37 ids, which `stratum-isometric icons` prints:

```text
block         cache         cardterminal  cloud         cronjob
cube          desktop       diamond       dns           document
firewall      function-module             image         laptop
loadbalancer  lock          mail          mailmultiple  mobiledevice
office        package-module              paymentcard   plane
printer       pyramid       queue         router        server
speech        sphere        storage       switch-module tower
truck         truck-2       user          vm
```

These are isometric drawings made for the Isoflow project. In the package's repository the collection has its own licence file, `collections/isoflow/LICENSE`, which begins "Copyright 2023 Mark Mankarious" and continues with the permission, condition and disclaimer paragraphs of the MIT licence. The names above are carried here; none of the drawings is.

There is no id `database`, `network`, `api`, `security` or `web` in the package. Use `storage` for a database, `router` or `switch-module` for network equipment, `server` or `vm` for a host, `loadbalancer`, `firewall`, `queue`, `cache`, `dns`, `user`, and `cloud` for something outside.

## The four other collections

They are other organisations' architecture icons, gathered into the package, and they are flat pictures, which the editor lays onto the tile. This skill carries none of their ids and none of their pictures. In the package's repository each collection's `LICENSE` file is one sentence pointing elsewhere:

| Collection | Its `LICENSE` file says |
|---|---|
| `aws` | "See the [AWS Architecture Center](https://aws.amazon.com/architecture/icons/) website for more information." |
| `azure` | "See the [Azure Icons](https://learn.microsoft.com/en-us/azure/architecture/icons/) website for more information." |
| `gcp` | "See the [Google Cloud Product Icons](https://cloud.google.com/icons) website for more information." |
| `kubernetes` | "See [this](https://github.com/kubernetes/community/tree/master/icons) community project for more information." |

The package's own `LICENSE` file reads, whole: "See individual folders in the `./src/collections` directory for licence information.", and its `package.json` gives the licence as "Varies". The published package holds no such directory: the five files are in the repository, under `collections/`.

The terms on those four pages are their publishers', and they were not read for this skill. They, and the publishers' rules for their names and marks, apply to the pictures wherever they go, which includes a diagram file that embeds them and an image exported from it. Read the page for a collection before you embed its icons in a file you will pass on, or publish a picture made with them.

To list a collection's ids, ask the installed package, in a directory where it is installed (the FossFLOW checkout after `npm ci`, for one):

```sh
node -p 'require("@isoflow/isopacks/dist/aws").default.icons.map((i) => i.id).join("\n")'
```

with `azure`, `gcp`, `kubernetes` or `isoflow` in place of `aws`. In the compact form you can also write an id you expect and open the file: an id the library does not know is shown with no picture and stops nothing. `stratum-isometric check` warns about an id that is neither one of the 37 nor begins `aws`, `azure`, `gcp` or `k8s`; it cannot tell whether an id with one of those prefixes exists.

## Icons in a full file

Three honest choices:

1. **No icons.** Leave `icon` off the items and `icons` empty. The file is valid; each item is its label on a tile with no picture.
2. **Your own.** Add an entry to `icons` with an `id`, a `name`, a `url` and `"collection": "imported"`, which is what the application calls an icon its user added. The `url` may be a `data:` URL holding an SVG or a bitmap you have the right to use. Set `isIsometric` to `true` only if the picture is already drawn in isometric view. [`../examples/bakery-full.json`](../examples/bakery-full.json) has one, a box drawn for this example in three flat colours.
3. **From the package.** Copy the entries you need out of the installed package into the file's `icons`:

   ```sh
   node -e '
   const pack = require("@isoflow/isopacks/dist/isoflow").default;
   const want = new Set(process.argv.slice(1));
   const icons = pack.icons
     .filter((icon) => want.has(icon.id))
     .map((icon) => ({ ...icon, collection: pack.id }));
   console.log(JSON.stringify(icons, null, 2));
   ' server storage
   ```

   This prints two entries, each with the picture as a `data:` URL of some kilobytes. The file then carries that artwork, under the collection's terms above: for the `isoflow` collection keep its copyright line and permission notice with any copy you pass on; for the other four, read the publisher's page first.

Or avoid the question: write the [compact form](compact.md), open it in the editor, and let the editor supply the pictures.

Neither snippet is needed to write or check a diagram, and the skill's catalogue entry does not require Node. Both were run on 29 December 2026 with Node 22.23.3 against `@isoflow/isopacks` 0.0.10.
