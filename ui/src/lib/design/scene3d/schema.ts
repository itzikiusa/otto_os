// Lightweight schema-only entry point for scene3d documents (types, MIME,
// starter constructors, and parser/validator/serializer). Importing this
// avoids pulling Scene3DViewport, Hierarchy, Inspector, or exporter code into
// pages that only create, detect, or validate scene3d artifacts.
export * from './types';
export { validate, parseScene, serializeScene, isSafeId, isHexColor, isColorRef, isDesignUri } from './validate';
export type { ValidationIssue, ValidationResult } from './validate';
