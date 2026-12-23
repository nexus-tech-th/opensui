export {
  WorkspaceInspectorPane,
  type WorkspaceInspectorPaneProps,
  type WorkspaceInspectorTab,
  type WorkspaceInspectorThread,
} from './WorkspaceInspectorPane';

export {
  extractTouchedFiles,
  extractVerificationOutputs,
  parseUnifiedDiff,
  selectActiveDiffSource,
  type ActiveDiffSource,
  type DiffFileStatus,
  type DiffLineKind,
  type ParsedDiffFile,
  type ParsedDiffHunk,
  type ParsedDiffLine,
  type TouchedFileEntry,
  type TouchedFileSource,
  type VerificationOutputEntry,
} from './diff-parser';
