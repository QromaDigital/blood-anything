import ignore from 'ignore'

export function ignores(patterns: string[], path: string): boolean {
  return ignore().add(patterns).ignores(path)
}
