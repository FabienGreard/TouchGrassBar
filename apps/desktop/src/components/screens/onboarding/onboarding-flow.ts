type OnboardingStep = "finish" | "profile" | "providers";

const onboardingSteps = [
  {
    actionLabel: "Continue",
    description: "Use the coding providers already available on this Mac.",
    key: "providers",
    label: "Providers",
    title: "Connect your providers",
  },
  {
    actionLabel: "Continue",
    description: "Create a Profile or select “I have a Profile” to add this Mac or recover access.",
    key: "profile",
    label: "Profile",
    title: "Set up your Profile",
  },
  {
    actionLabel: "Finish setup",
    description: "You’re ready to use TouchGrassBar.",
    key: "finish",
    label: "Finish",
    title: "Finish setup",
  },
] as const;

export { onboardingSteps };
export type { OnboardingStep };
