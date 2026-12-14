# Comparing saved npm dependency trees

Run the comparison from the Otto repository root with an existing full export
and, optionally, a production export from the same revision.

```sh
node ui/scripts/dependency-inventory.mjs all.json prod.json > inventory.json
node ui/scripts/dependency-inventory.mjs all.json > full-only.json
cd ui && npm run test:unit -- unit/dependencyInventory.test.ts
```

The script reads local JSON files and writes one JSON document to stdout.
It runs no package manager or repository code. It omits input paths,
resolved URLs and diagnostic strings. The report includes package names
and versions, so review it before sharing private project results.

| Exit | Status | Meaning |
| --- | --- | --- |
| 0 | `ok` | The supplied trees parsed and npm reported no problems. |
| 1 | `incomplete` | npm reported an error or package issue, a nonempty leaf lacks a version, or the production export contains versions absent from the full export. Inspect the per-tree status and counts. |
| 2 | `invalid` | An input was unreadable, malformed, outside the supported JSON shape, or had a different root name or version. |

## Measurements

The saved exports came from clean copies of the root manifest, lockfile and
workspace manifests. The full listing used
`npm ls --offline --all --ignore-scripts --package-lock-only --no-audit --no-fund --json`.
The production listing added `--omit=dev`. The control used only the npm CLI
root manifest and lockfile. The pinned revisions were
[npm/cli at 7ea1056](https://github.com/npm/cli/tree/7ea10560f3c096d44c241c756e262d78769f5f38)
and [nodejs/undici at 2d940c4](https://github.com/nodejs/undici/tree/2d940c44f65d9a840bb4d58cd57195b08a79df3f).

| Package and scope | Status | Versioned occurrences | Names | Name/version pairs | Empty placeholders | Max depth |
| --- | --- | ---: | ---: | ---: | ---: | ---: |
| npm 12.2.3, full | incomplete | 2,390 | 855 | 1,009 | 15 | 10 |
| npm 12.2.3, production | ok | 361 | 146 | 148 | 1 | 5 |
| npm 12.2.3, full without workspace manifests | incomplete | 2,400 | 855 | 1,009 | 15 | 10 |
| undici 8.14.1, full | ok | 1,160 | 495 | 584 | 13 | 10 |
| undici 8.14.1, production | ok | 0 | 0 | 0 | 0 | 0 |

The npm CLI exports shared 148 name/version pairs. The full listing had
861 additional pairs and reported `ELSPROBLEMS` for an invalid
`conventional-commits-filter@3.0.0`. Removing workspace manifests produced
14 extraneous entries, while the number of distinct pairs stayed at 1,009.
A comparison of unique counts alone would miss that change.

Undici's production export identified the root package and contained no
dependencies. All 584 observed pairs disappeared with `--omit=dev`.
An absent production export leaves the `production` and `uniqueVersions`
comparison fields out of the report.

One longest npm CLI production chain ran five levels deep.

```text
make-fetch-happen@16.0.1
  @npmcli/agent@5.0.2
    socks-proxy-agent@10.1.0
      socks@2.8.9
        ip-address@10.7.5
```

## Interpretation and limits

- The root is depth zero and excluded from counts. Each versioned occurrence
  counts once for every path printed by npm, including flagged rows. Empty
  objects count separately without assuming why a version was omitted.
- The script uses the dependency key and version exactly as listed. Aliases
  may give the same underlying package different identities. Where paths tie
  in depth, the first printed path wins.
- `allOnly`, `shared` and `productionOnly` compare sets of name/version pairs.
  `allOnly` measures the observed difference after omitting development
  dependencies. Incomplete exports make that difference provisional.
- The script checks root identity. Keep revision, package manager, platform
  and flags consistent when collecting the two exports. A matching name
  and version alone cannot establish identical inputs.
- The depth is bounded by the paths present in the saved output. npm may
  abbreviate repeated subtrees. A listed path provides no evidence of
  runtime execution, and these counts measure dependency inventory only.

## Repeated package warnings

Count distinct identities alongside the number of paths that contain them.
`directVersions` counts versions printed at the first level and
`transitiveOnlyVersions` counts versions absent from that first level.
Their sum is `uniqueVersions`. A direct dependency repeated below another
package contributes once to `directAlsoNested`.

`invalid`, `missing` and `extraneous` count occurrences.
`uniqueInvalidVersions` and `uniqueExtraneousVersions` count distinct versioned
packages in those occurrences. `uniqueMissingNames` uses only the name because
a missing entry may have no resolved version. Multiple requirements can
disagree about the same version. Keep the original npm output when reviewing
individual constraints.
