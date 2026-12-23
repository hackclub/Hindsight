import { defineMeta } from "blume";

export default defineMeta({
  title: "Your dashboard",
  icon: "layout-dashboard",
  order: 4,
  pages: [
    "index",
    "today",
    "projects",
    "recaps",
    "snapshots",
    "usage",
    "leaderboard",
    "profile",
    "settings",
    "slack",
  ],
});
