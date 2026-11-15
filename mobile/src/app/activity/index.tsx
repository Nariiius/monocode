import { useLocalSearchParams } from "expo-router";

import { ActivityScreen } from "@/features/sessions/activity/ActivityScreen";

export default function ActivityRoute() {
  const { conversationId } = useLocalSearchParams<{ conversationId?: string }>();
  return <ActivityScreen conversationId={String(conversationId ?? "")} />;
}
