cask "bitchord-pc" do
  arch arm: "aarch64", intel: "x86_64"

  version "2.3.1"
  sha256 arm:   "1ceab45e424e00c5b928b5ff7dd3c00e117f4f3cb148e8565c7213dc98db30c0",
         intel: "b472671a5c4eef6cd46cedfc79ad9abfa5975f0b409b9972e246cb7c29722c33"

  url "https://github.com/aaditya079/BitChord-PC/releases/download/v#{version}/bitchord-setup-#{version}-macos-#{arch}.dmg",
      verified: "github.com/aaditya079/BitChord-PC/"
  name "BitChord PC"
  desc "Fast, native YouTube Music desktop client built in Rust"
  homepage "https://app.bitchord-pc.workers.dev/"

  livecheck do
    url :url
    strategy :github_latest
  end

  app "BitChord.app"

  zap trash: [
    "~/Library/Application Support/ytm-rs",
    "~/Library/Caches/ytm-rs",
  ]
end
