cask "ebb" do
  version "26.4.1"
  # Replace :no_check with the DMG sha256 from SHA256SUMS.txt (populated automatically in dist/ebb.rb on release).
  sha256 :no_check

  url "https://github.com/minhntothex/ebb/releases/download/#{version}/ebb-#{version}-macos-universal.dmg"
  name "Ebb"
  desc "Minimal macOS Menu Bar monitor for Claude Code, OpenAI Codex, and Antigravity CLI quota"
  homepage "https://github.com/minhntothex/ebb"

  depends_on macos: ">= :ventura"

  app "Ebb.app"

  caveats <<~EOS
    Ebb.app is ad-hoc signed. If macOS Gatekeeper blocks the first launch, run:
      xattr -dr com.apple.quarantine /Applications/Ebb.app

    For Antigravity CLI 1.5.22 or later, turn on Settings → Show Agy.
    To enable Claude Code quota updates while preserving the existing statusLine:
      /Applications/Ebb.app/Contents/MacOS/ebb setup-claude-statusline --apply
  EOS

  zap trash: [
    "~/Library/Application Support/Ebb",
    "~/Library/LaunchAgents/com.minhntothex.ebb.plist",
  ]
end
