// Dedicated Updates screen (Master Blueprint §7): chronological feed of recently fetched
// chapters across all favorite library manga, with one-click jump into the reader.
import { useQuery } from "@tanstack/react-query";
import { Bell, BookOpen, CheckCircle2, RefreshCw } from "lucide-react";
import { api, type LibraryUpdateItemDto } from "../../api/commands";
import { Cover, EmptyState, ErrorState, Loading, OutlinedButton, PrimaryButton } from "../../components/ui";
import type { CmdError } from "../../gen/CmdError";
import { relativeDate } from "../../lib/chapters";
import { useUi } from "../../store/ui";
import st from "../Settings/Settings.module.css";

function dateBucket(ms: number): string {
  if (!ms) return "Earlier";
  const d = new Date(ms);
  const now = new Date();
  const diffDays = Math.floor((now.setHours(0, 0, 0, 0) - new Date(d.getFullYear(), d.getMonth(), d.getDate()).getTime()) / 86_400_000);
  if (diffDays <= 0) return "Today";
  if (diffDays === 1) return "Yesterday";
  if (diffDays < 7) return "This Week";
  return d.toLocaleDateString(undefined, { month: "short", year: "numeric" });
}

export function UpdatesScreen() {
  const openReader = useUi((u) => u.openReader);
  const select = useUi((u) => u.select);
  const setScreen = useUi((u) => u.setScreen);

  const q = useQuery({
    queryKey: ["library-updates"],
    queryFn: () => api.libraryUpdates(150),
    staleTime: 30_000,
  });

  if (q.isPending) return <Loading label="Loading chapter updates…" />;
  if (q.isError) return <ErrorState message={(q.error as unknown as CmdError).message} onRetry={() => void q.refetch()} />;

  const items = q.data ?? [];
  const grouped = new Map<string, LibraryUpdateItemDto[]>();
  for (const item of items) {
    const ts = item.dateFetch || item.dateUpload;
    const key = dateBucket(ts);
    const list = grouped.get(key) ?? [];
    list.push(item);
    grouped.set(key, list);
  }

  return (
    <div className={st.screen}>
      <div className={st.col}>
        <div style={{ display: "flex", alignItems: "center", justifyContent: "space-between", gap: 12 }}>
          <h1 className={st.title}>Updates</h1>
          <OutlinedButton onClick={() => void q.refetch()} busy={q.isFetching}>
            <RefreshCw size={15} /> {q.isFetching ? "Refreshing…" : "Refresh"}
          </OutlinedButton>
        </div>

        {items.length === 0 ? (
          <EmptyState
            icon={Bell}
            title="No chapter updates yet"
            detail="Add online manga to your Library and update them to see new chapters appear here in chronological order."
          />
        ) : (
          Array.from(grouped.entries()).map(([bucket, group]) => (
            <div key={bucket}>
              <div className={st.section}>{bucket}</div>
              <div role="list" style={{ display: "flex", flexDirection: "column", gap: 6 }}>
                {group.map((item) => (
                  <div
                    key={item.chapterId}
                    className={st.row}
                    role="listitem"
                    style={{
                      opacity: item.read ? 0.58 : 1,
                      borderRadius: "var(--tm-radius-md)",
                      background: "var(--tm-color-surface)",
                      padding: "10px 14px",
                    }}
                  >
                    <div
                      style={{ width: 38, height: 54, flex: "none", borderRadius: 4, overflow: "hidden", cursor: "pointer" }}
                      onClick={() => {
                        select(item.mangaId);
                        setScreen("library");
                      }}
                    >
                      <Cover mangaId={item.mangaId} title={item.mangaTitle} width={38} height={54} />
                    </div>
                    <div className={st.rowText}>
                      <span
                        className={st.rowTitle}
                        style={{ cursor: "pointer" }}
                        onClick={() => {
                          select(item.mangaId);
                          setScreen("library");
                        }}
                      >
                        {item.mangaTitle}
                      </span>
                      <span className={st.rowDesc}>
                        {item.chapterName}
                        {item.scanlator ? ` · ${item.scanlator}` : ""}
                        {(item.dateFetch || item.dateUpload) > 0 && ` · ${relativeDate(item.dateFetch || item.dateUpload)}`}
                      </span>
                    </div>
                    {item.read ? (
                      <CheckCircle2 size={16} style={{ opacity: 0.5, marginRight: 6 }} aria-label="Read" />
                    ) : null}
                    <PrimaryButton
                      onClick={() => {
                        void api.predictRecordOpen(`${item.sourceId}:${item.mangaId}`, String(item.chapterId), Math.floor((item.dateUpload || 0) / 1000) || undefined);
                        openReader({ mangaId: item.mangaId, chapterId: item.chapterId });
                      }}
                    >
                      <BookOpen size={14} /> Read
                    </PrimaryButton>
                  </div>
                ))}
              </div>
            </div>
          ))
        )}
      </div>
    </div>
  );
}
