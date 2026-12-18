// Writing skills to the runtime's own directory.
//
// The inventory is scanned from disk, so these commands only put a folder where
// the runtime looks and then re-scan: "installed" always means the file exists.

import { invokeHost, isTauriHost } from '../../host/tauri'

export function hasSkillHost(): boolean {
  return isTauriHost()
}

export async function createSkill(name: string, description: string, body: string): Promise<string> {
  return invokeHost<string>('skill_create', { name, description, body })
}

export async function importSkill(path: string): Promise<string> {
  return invokeHost<string>('skill_import', { path })
}

export async function removeSkill(path: string): Promise<void> {
  await invokeHost('skill_remove', { path })
}

export interface SkillFile {
  path: string
  size: number
}

export interface SkillDetail {
  path: string
  root: string
  name: string
  description: string
  state: string
  reason: string | null
  text: string
  files: SkillFile[]
}

export interface SkillFileContent {
  path: string
  content: string
  size: number
}

/** Open the installed skill's manifest and file list. */
export async function readSkill(path: string): Promise<SkillDetail> {
  return invokeHost<SkillDetail>('skill_detail', { path })
}

/** Read one text file inside the skill folder. */
export async function readSkillFile(path: string, file: string): Promise<SkillFileContent> {
  return invokeHost<SkillFileContent>('skill_read_file', { path, file })
}

/** Save one text file inside the skill folder. */
export async function saveSkillFile(path: string, file: string, content: string): Promise<void> {
  await invokeHost('skill_save_file', { path, file, content })
}
