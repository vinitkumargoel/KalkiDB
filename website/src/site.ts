// Whether visitors can reach the repository, the downloads and the Docker image. All three are private today, so the site must not send
// anyone there. Turn this on in the same change that makes them public: the links and the commands to install appear by themselves.
export const published = false;

export const repository = "https://github.com/vinitkumargoel/kalkidb";
export const image = "ghcr.io/vinitkumargoel/kalkidb";

export const nav = [
  { href: "/guide", label: "Guide" },
  { href: "/numbers", label: "Numbers" },
];
