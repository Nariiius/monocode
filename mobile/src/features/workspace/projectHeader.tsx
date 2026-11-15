import { Icon } from "@/ui/Icon";

/** A project screen's pages, left to right. Changes is hidden for now; its
 *  view is kept for when it comes back. */
export const PROJECT_VIEWS = ["chat", "files"] as const;
export type ProjectView = (typeof PROJECT_VIEWS)[number];

/** The project screen's view switch: the sessions home, then the files. */
export function projectSegments() {
  return [
    {
      value: "chat" as const,
      label: "New",
      icon: <Icon name="compose" size={18} />,
    },
    {
      value: "files" as const,
      label: "Files",
      icon: <Icon name="folder" size={18} />,
    },
  ];
}
