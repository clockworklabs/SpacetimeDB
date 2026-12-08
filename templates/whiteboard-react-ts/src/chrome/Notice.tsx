import { useSession } from '../board/session.ts';
import { useStore } from '../util/store.ts';

/** The latest message, in a fixed slot above the toolbar. */
export const Notice = () => {
  const s = useSession();
  const notice = useStore(s.ui, u => u.notice);
  return (
    <div className="notice-slot" role="status" aria-live="polite">
      {notice && (
        <div key={notice.id} className="notice">
          <span className="notice-mark" />
          {notice.text}
        </div>
      )}
    </div>
  );
};
