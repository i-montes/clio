/** Clio's letter mark, as the icons draw it. */
export function Logo({ className }: { className?: string }) {
  return (
    <svg viewBox="0 0 64 64" className={className} aria-hidden="true">
      <rect width="64" height="64" rx="14" className="fill-stone-900 dark:fill-stone-100" />
      <path
        d="M44.5 21.5a16 16 0 1 0 0 21"
        fill="none"
        strokeWidth="7"
        strokeLinecap="round"
        className="stroke-stone-50 dark:stroke-stone-900"
      />
      <circle cx="46" cy="32" r="4" className="fill-brand" />
    </svg>
  );
}
