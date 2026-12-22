cask "bitchord-pc" do
  arch arm: "aarch64", intel: "x86_64"

  version "2.7.7"
  sha256 arm:   "9cc8e1208047f0d28ad47f8aa857380b4c233a60e00f4e51da058139418ce299",
         intel: "ee7b2a0a38b54a8dd1795aab2d86183c767cc167f435d3dd93742224e73a2bdf"

  url "https://github.com/aaditya079/BitChord-PC/releases/download/v#{version}/bitchord-setup-#{version}-macos-#{arch}.dmg",
      verified: "github.com/aaditya079/BitChord-PC/"
  name "BitChord PC"
  desc "Fast, native YouTube Music desktop client built in Rust"
  homepage "https://app.bitchord-pc.workers.dev/"

  livecheck do
    url :url
    strategy :github_latest
  end

  app "bitchord.app"

  zap trash: [
    "~/Library/Application Support/ytm-rs",
    "~/Library/Caches/ytm-rs",
  ]
end
