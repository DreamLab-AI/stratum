// How ../golden/upstream.tsv and ../golden/examples.upstream.tsv were made.
//
// This file is not part of the command and nothing here builds or runs it.
// It is a Jest test for the FossFLOW library: copied into a checkout of
// that library, it passes every .json file of a directory through the
// library's own path for an opened file and writes what the library said.
// ../../README.md has the commands. It is first-party, AGPL-3.0-only, and
// holds nothing of the library but the two names it imports and the keys
// of the parameters by which the library's issues are told apart.
import * as fs from 'fs';
import * as path from 'path';
import { modelSchema } from 'src/schemas/model';
import { transformFromCompactFormat } from 'src/utils/exportOptions';

// A reference issue reaches the schema library as a custom issue with a
// message and parameters, and without the name of its type. Each type in
// src/schemas/validation.ts has its own set of parameter keys.
const TYPES: Record<string, string> = {
  'anchor,connector,view': 'INVALID_ANCHOR_REF',
  'anchor,connector,view,viewItem': 'INVALID_ANCHOR_TO_VIEW_ITEM_REF',
  'connector,destAnchor,srcAnchor,view': 'INVALID_ANCHOR_TO_ANCHOR_REF',
  'color,connector,view': 'INVALID_CONNECTOR_COLOR_REF',
  'connector,view': 'CONNECTOR_TOO_FEW_ANCHORS',
  'color,rectangle,view': 'INVALID_RECTANGLE_COLOR_REF',
  'modelItem,view': 'INVALID_VIEW_ITEM_TO_MODEL_ITEM_REF',
  'icon,modelItem': 'INVALID_MODEL_TO_ICON_REF'
};

test('corpus', () => {
  const dir = process.env.CORPUS_DIR as string;
  const out = process.env.CORPUS_OUT as string;
  const lines: string[] = [];
  const files = fs
    .readdirSync(dir)
    .filter((name) => name.endsWith('.json'))
    .sort((a, b) => (a < b ? -1 : a > b ? 1 : 0));

  for (const file of files) {
    let raw: any;
    try {
      raw = JSON.parse(fs.readFileSync(path.join(dir, file), 'utf8'));
    } catch {
      lines.push([file, 'reject', 'JSON'].join('\t'));
      continue;
    }

    // As MainMenu.tsx does when a file is opened.
    let data = raw;
    let form = 'full';
    try {
      if (raw._?.f === 'compact') {
        form = 'compact';
        data = transformFromCompactFormat(raw);
      }
    } catch {
      lines.push([file, 'reject', 'THROW'].join('\t'));
      continue;
    }

    // As useInitialDataManager.ts does before it loads a model.
    const result = modelSchema.safeParse(data);
    if (result.success) {
      lines.push([file, 'accept', form].join('\t'));
      continue;
    }
    const issues = result.error.errors
      .map((issue) => {
        if (issue.code !== 'custom') {
          return `${issue.code}@${issue.path.join('.')}`;
        }
        const keys = Object.keys(issue.params ?? {}).sort().join(',');
        return `custom:${TYPES[keys] ?? `unknown(${keys})`}`;
      })
      .sort((a, b) => (a < b ? -1 : a > b ? 1 : 0))
      .join(' ');
    lines.push([file, 'reject', issues].join('\t'));
  }

  fs.writeFileSync(out, `${lines.join('\n')}\n`);
});
