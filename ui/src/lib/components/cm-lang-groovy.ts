// Groovy for Jenkinsfile, *.jenkinsfile and *.groovy (langForPath.ts): CodeMirror's Groovy
// stream mode (@codemirror/legacy-modes: GStrings with ${…}, slashy strings, closures,
// annotations) instead of the Java grammar, with indentation folding.
import { StreamLanguage } from '@codemirror/language';
import { groovy } from '@codemirror/legacy-modes/mode/groovy';
import type { Extension } from '@codemirror/state';
import { indentFold } from './cm-langs-config.ts';

const groovyStream = StreamLanguage.define(groovy);

export function groovyLang(): Extension {
  return [groovyStream, indentFold];
}
