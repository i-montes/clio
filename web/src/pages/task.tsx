import { ArrowLeft } from "lucide-react";
import { Link, Navigate, useParams } from "react-router";

import { useLive } from "../api/client";
import { TasksSchema } from "../api/schemas";
import { press } from "../components/design";
import { useT } from "../i18n";
import { onIt } from "../lib/tasks";
import { cn } from "../lib/utils";
import { TASKS } from "./approvals";
import { Conversation } from "./chat";

/** A task that is done apart (S-100): its conversation, as it goes, and once it is closed only to be read. */
export function TaskPage() {
  const { id } = useParams();
  const w = useT().web.ap;
  const board = useLive(TASKS, TasksSchema);
  const task = board.data?.tasks.find((x) => x.id === id);
  if (board.error || (board.data && !task?.work)) return <Navigate to="/approvals" replace />;
  if (!task?.work) return null;
  return (
    <div className="flex h-full flex-col">
      <div className="z-10 flex h-[62px] shrink-0 items-center gap-2 pr-3 pl-[62px] md:h-[52px] md:pl-4">
        <Link to="/approvals" aria-label={w.back} title={w.back} className={cn("grid size-9 shrink-0 place-items-center rounded-full text-ink2", press)}>
          <ArrowLeft className="size-[19px]" strokeWidth={1.7} />
        </Link>
        <div className="min-w-0">
          <h1 className="truncate text-sm font-medium">{task.title}</h1>
          <p role="status" className="truncate text-[12.5px] text-muted-foreground">
            {(task.state !== "cerrada" && onIt(task.work, w.work)) || w.states[task.state]}
          </p>
        </div>
      </div>
      <div className="min-h-0 flex-1 pb-[74px] md:pb-0">
        <Conversation key={task.work.key} channel={task.work.key} narrow closed={task.state === "cerrada"} />
      </div>
    </div>
  );
}
