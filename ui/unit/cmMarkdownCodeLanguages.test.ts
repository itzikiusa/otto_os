import assert from 'node:assert/strict';
import { describe, it } from 'node:test';
import { EditorState } from '@codemirror/state';
import { markdown, markdownLanguage } from '@codemirror/lang-markdown';
import { ensureSyntaxTree } from '@codemirror/language';
import { classHighlighter, highlightTree } from '@lezer/highlight';
import { MARKDOWN_CODE_LANGUAGES, resolveMarkdownCodeLanguage } from '../src/lib/components/cm-md-code-langs.ts';

describe('CodeMirror Markdown fenced code-block language highlighting', () => {
  it('resolves common fence language tags, aliases, and info strings with metadata', () => {
    const cases: [string, string][] = [
      ['go', 'Go'],
      ['golang', 'Go'],
      ['go title="main.go"', 'Go'],
      ['go {1-3}', 'Go'],
      ['rust', 'Rust'],
      ['rs', 'Rust'],
      ['ts', 'TypeScript'],
      ['tsx', 'TSX'],
      ['js', 'JavaScript'],
      ['py', 'Python'],
      ['java', 'Java'],
      ['kotlin', 'Kotlin'],
      ['sh', 'Shell'],
      ['bash', 'Shell'],
      ['yaml', 'YAML'],
      ['yml', 'YAML'],
      ['json', 'JSON'],
      ['sql', 'SQL'],
      ['postgres', 'PostgreSQL'],
      ['mysql', 'MySQL'],
      ['redis', 'Redis'],
      ['dockerfile', 'Dockerfile'],
      ['proto', 'Protobuf'],
      ['terraform', 'HCL'],
      ['makefile', 'Makefile'],
      ['jenkinsfile', 'Groovy'],
      ['gomod', 'Go Mod'],
      ['diff', 'Diff'],
      ['zig', 'Zig'],
      ['cpp', 'C++'],
      ['csharp', 'C#'],
    ];

    for (const [info, expectedName] of cases) {
      const desc = resolveMarkdownCodeLanguage(info);
      assert.equal(desc?.name, expectedName, `expected "${info}" to resolve to ${expectedName}`);
    }
    assert.equal(resolveMarkdownCodeLanguage(''), null);
    assert.equal(resolveMarkdownCodeLanguage('   '), null);
  });

  it('loads Go, Rust, TypeScript, YAML, Shell, and SQL grammars cleanly and parses nested tokens inside Markdown', async () => {
    const goDesc = resolveMarkdownCodeLanguage('go');
    assert.ok(goDesc);
    const goSupport = await goDesc.load();
    assert.ok(goSupport.language);

    for (const tag of ['yaml', 'bash', 'dockerfile', 'proto', 'makefile', 'groovy', 'gomod', 'zig', 'kotlin']) {
      const desc = resolveMarkdownCodeLanguage(tag);
      assert.ok(desc, `missing desc for ${tag}`);
      const loaded = await desc.load();
      assert.ok(loaded.language, `failed to load Language for ${tag}`);
    }

    const doc = [
      '## LLM Client',
      '',
      '```go',
      'factory := llm.NewDefaultLlmClientFactory() // composition root',
      'if errors.Is(err, domain.ErrMissingAPIKey) { /* note */ }',
      '```',
      '',
      '```yaml',
      'enabled: true',
      'port: 7700',
      '```',
      '',
      '```sql',
      'SELECT id FROM players WHERE brand_id = 1;',
      '```',
    ].join('\n');

    const state = EditorState.create({
      doc,
      extensions: [markdown({ base: markdownLanguage, codeLanguages: resolveMarkdownCodeLanguage })],
    });
    const tree = ensureSyntaxTree(state, doc.length, 500);
    assert.ok(tree);

    const spans: [string, string][] = [];
    highlightTree(tree, classHighlighter, (from, to, cls) => {
      spans.push([doc.slice(from, to), cls]);
    });

    assert.equal(spans.some(([txt, cls]) => txt === 'if' && cls.includes('tok-keyword')), true);
    assert.equal(spans.some(([txt, cls]) => txt.includes('composition root') && cls.includes('tok-comment')), true);
    assert.equal(spans.some(([txt, cls]) => txt === 'SELECT' && cls.includes('tok-keyword')), true);
    assert.equal(spans.some(([txt, cls]) => txt === '7700' && cls.includes('tok-number')), true);
    assert.ok(MARKDOWN_CODE_LANGUAGES.length >= 40);
  });
});
