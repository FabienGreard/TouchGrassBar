import type { ComputerPlatform } from "@touchgrass/contracts";

const platformNames = { macos: "Mac", linux: "Linux", unknown: "Computer" } as const;

// The server stores no computer name. Use the same name in Settings and the panel.
export function computerName(computer: { generation: number; platform: ComputerPlatform }) {
  return `${platformNames[computer.platform]} ${computer.generation}`;
}
