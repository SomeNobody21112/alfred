#!/usr/bin/env python3
"""Record sir reading Alfred-style sentences, so speech recognition can be tested
(and later tuned) on his own voice, accent and the names he actually says.

    python3 evals/record_my_voice.py          # Enter to start, Enter to stop, per sentence
    python3 evals/stt_eval.py --mine ~/.local/share/alfred/my-voice

Saves NN.wav + NN.txt to ~/.local/share/alfred/my-voice (outside the repo: a
voice is personal data). Re-running skips sentences already recorded; delete a
.txt to redo it. Speak as you normally talk to Alfred, at your usual distance.
"""
import signal
import subprocess
import sys
from pathlib import Path

OUT = Path.home() / ".local/share/alfred/my-voice"
MIC = "alfred_mic"  # the same noise-suppressed source Alfred listens on

SENTENCES = [
    "Alfred, play Loser by Tame Impala.",
    "Play some songs by Anirudh Ravichander.",
    "Shuffle my Tamil love songs playlist.",
    "Play the album Currents in the background.",
    "Pause the music and go back ten seconds.",
    "Turn the volume up to sixty percent.",
    "Set a timer for twenty five minutes.",
    "Wake me up at six thirty tomorrow morning.",
    "Remind me at five pm to call Amma.",
    "What's the weather in Coimbatore today?",
    "Will it rain in Chennai this evening?",
    "Open Brave and go to github dot com.",
    "Open VS Code and start Claude on the alfred project.",
    "Find my resume and read it out.",
    "What's on my screen right now?",
    "Take a screenshot of the whole screen.",
    "Add buy vegetables from the market to my to do list.",
    "What's on my to do list for today?",
    "Remember that the Wi-Fi password is on the fridge.",
    "Who won the India versus Australia match yesterday?",
    "When is the next Rajinikanth movie releasing?",
    "Tell me about A P J Abdul Kalam.",
    "Connect my Rockerz headphones.",
    "Turn off Bluetooth and turn on Wi-Fi.",
    "Lower the brightness a little.",
    "How much battery do I have left?",
    "Switch to workspace three and close Firefox.",
    "Search the web for cheap flights from Chennai to Delhi.",
    "What's in the news today?",
    "Lock the screen, I'm going out.",
    "That's all, thank you Alfred.",
    "Alfred, go to sleep.",
    "Alfred, wake up.",
    "Read my notes from yesterday.",
    "Play my liked songs on shuffle.",
    "Skip to the next song.",
    "Set the brightness to seventy percent.",
    "What was I working on this afternoon?",
    "Open the file manager in my Downloads folder.",
    "Copy my email address to the clipboard.",
]


def record(path: Path) -> None:
    # pw-record writes a proper WAV header when stopped with SIGINT.
    rec = subprocess.Popen(["pw-record", "--target", MIC, "--rate", "16000", "--channels", "1",
                            "--format", "s16", str(path)], stderr=subprocess.DEVNULL)
    input("  recording... press Enter when done ")
    rec.send_signal(signal.SIGINT)
    rec.wait(timeout=5)


def main() -> None:
    OUT.mkdir(parents=True, exist_ok=True)
    # A .wav without its .txt is an interrupted take: record it again.
    todo = [(i, s) for i, s in enumerate(SENTENCES, 1) if not (OUT / f"{i:02}.txt").exists()]
    print(f"{len(SENTENCES) - len(todo)}/{len(SENTENCES)} already recorded. Ctrl+C to stop any time.\n")
    for i, sentence in todo:
        print(f"[{i}/{len(SENTENCES)}] {sentence}")
        input("  press Enter, then read it ")
        wav = OUT / f"{i:02}.wav"
        record(wav)
        if wav.stat().st_size < 16000:  # under half a second: almost certainly a slip
            wav.unlink()
            print("  too short, skipped (run again to redo it)\n")
            continue
        (OUT / f"{i:02}.txt").write_text(sentence + "\n")
        print()
    print(f"Done. Test: python3 evals/stt_eval.py --mine {OUT}")


if __name__ == "__main__":
    try:
        main()
    except KeyboardInterrupt:
        sys.exit("\nStopped; run again to continue where you left off.")
