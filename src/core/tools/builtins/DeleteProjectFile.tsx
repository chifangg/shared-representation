import { useEffect, useRef } from "react";
import { Loader2, Trash2 } from "lucide-react";
import type { ClientToolProps } from "@/core/tools/registry";
import { useProject } from "@/core/project";

interface DeleteProjectFileInput {
  path: string;
}

type DeleteProjectFileResult =
  | { ok: true; path: string; deleted: true }
  | { ok: false; path: string; error: string };

/**
 * Invisible handler for `delete_project_file`. Some study tasks require
 * that a module no longer exist (their suite asserts a
 * ModuleNotFoundError on import), which no write can express: agents
 * without this tool either stall asking for help or fake it by leaving
 * a file whose body raises. The deletion flows through
 * `useProject().deleteFile`, so the in-memory project, the open tabs,
 * and (when folder sync is connected) the on-disk clone all agree the
 * file is gone.
 */
export function DeleteProjectFile({
  input,
  resolve,
}: ClientToolProps<DeleteProjectFileInput, DeleteProjectFileResult>) {
  const { files, deleteFile } = useProject();
  const resolvedRef = useRef(false);

  useEffect(() => {
    if (resolvedRef.current) return;
    resolvedRef.current = true;

    const path = input.path?.trim();
    if (!path) {
      resolve({ ok: false, path: path ?? "", error: "empty path" });
      return;
    }
    const existing = files.find((f) => f.path === path);
    if (!existing) {
      resolve({
        ok: false,
        path,
        error: `file not found in uploaded project: ${path}. Check the exact path in <project_tree>; maybe it is already deleted.`,
      });
      return;
    }
    deleteFile(path);
    resolve({ ok: true, path, deleted: true });
  }, [files, input.path, deleteFile, resolve]);

  return (
    <div className="flex items-center gap-2 rounded-md border border-[#78716C]/20 bg-[#F5F5F4] px-3 py-1.5 text-xs text-[#78716C]">
      <Loader2 className="h-3 w-3 animate-spin" strokeWidth={2} />
      <Trash2 className="h-3 w-3" strokeWidth={2} />
      <span className="truncate font-mono">{input.path}</span>
      <span className="ml-auto shrink-0 text-[#78716C]/70">deleting</span>
    </div>
  );
}
