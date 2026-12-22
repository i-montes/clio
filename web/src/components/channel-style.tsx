import {
  BookOpen,
  Briefcase,
  Calendar,
  Camera,
  Code,
  FileText,
  Globe,
  Hash,
  Heart,
  House,
  KeyRound,
  LayoutGrid,
  Lightbulb,
  Lock,
  type LucideIcon,
  MessageCircle,
  Network,
  Newspaper,
  Pencil,
  Pin,
  Plane,
  Radar,
  Search,
  Shield,
  ShoppingCart,
  Star,
  Users,
  Wallet,
  Moon,
} from "lucide-react";

import { cn } from "../lib/utils";

// A channel's icon and colour, each from the closed set the server keeps (`channels::ICONS` and
// `channels::COLORS`): the page draws only these names, and the server refuses any other.

export const ICONS: Record<string, LucideIcon> = {
  hash: Hash,
  chat: MessageCircle,
  news: Newspaper,
  file: FileText,
  radar: Radar,
  wallet: Wallet,
  moon: Moon,
  grid: LayoutGrid,
  shield: Shield,
  pencil: Pencil,
  network: Network,
  search: Search,
  lock: Lock,
  key: KeyRound,
  pin: Pin,
  calendar: Calendar,
  home: House,
  briefcase: Briefcase,
  book: BookOpen,
  heart: Heart,
  star: Star,
  globe: Globe,
  code: Code,
  camera: Camera,
  plane: Plane,
  cart: ShoppingCart,
  users: Users,
  lightbulb: Lightbulb,
};

/** The colours in their order on the dialog (two rows of five); each is `.ch-<key>` in the CSS. */
export const COLORS = ["pink", "rose", "peach", "orange", "mustard", "green", "teal", "slate", "blue", "lilac"] as const;

/** `.ch-<key>` sets `--ch`; none: the ink. Only names of the set, and `main`, become a class. */
export const colorClass = (color?: string | null) =>
  color && [...COLORS, "main"].includes(color) ? `ch-${color}` : "ch-none";

/** A channel's colour: the main chat's is Clio's own. */
export const colorOf = (c?: { main: boolean; color?: string | null }) => (c?.main ? "main" : c?.color);

/** A channel's icon on its tile, in its colour: `#` when it has none. */
export function ChannelIcon({
  icon,
  color,
  className,
  size = "size-[17px]",
}: {
  icon?: string | null;
  color?: string | null;
  className?: string;
  size?: string;
}) {
  const Icon = (icon && ICONS[icon]) || Hash;
  return (
    <span
      aria-hidden="true"
      className={cn("ch-tile grid size-[34px] shrink-0 place-items-center rounded-[10px]", colorClass(color), className)}
    >
      <Icon className={size} strokeWidth={1.7} />
    </span>
  );
}
