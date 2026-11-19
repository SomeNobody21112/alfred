# Alfred on the phone

Goal: Alfred answers calls to your Android phone, speaks with the caller,
takes messages or answers simple questions, and tells you what happened.
No paid phone line: the laptop acts as a Bluetooth hands-free kit for the
phone, the same way a car does.

## What is already verified on this laptop (2026-11-19)

| Piece | State |
|-------|-------|
| PipeWire 1.6.11 (telephony needs ≥ 1.3.82) | ✅ installed |
| `org.pipewire.Telephony` D-Bus service (answer, hang up, dial, caller ID) | ✅ running in the session |
| Bluetooth adapter advertises the **Handsfree** profile (`0000111e`) | ✅ |
| A phone paired to the laptop | ❌ only headphones are paired |

## How a call will flow

1. The phone rings. PipeWire publishes the call on D-Bus with the caller's
   number.
2. A desktop notification offers **Answer myself / Let Alfred take it /
   Decline**. With no answer after a few rings, Alfred takes it.
3. Alfred answers (`org.pipewire.Telephony.Call1.Answer`). The call's audio
   appears as a PipeWire source (the caller) and sink (to the caller).
4. A [Pipecat](https://github.com/pipecat-ai/pipecat) pipeline (BSD-2)
   runs on those two audio nodes: Silero VAD for turn-taking and
   interruptions → Whisper speech-to-text → the LLM with Alfred's phone
   prompt → Kokoro `bm_lewis` voice → back to the caller.
5. On hang-up, a summary (who called, what they wanted, what Alfred
   promised) goes to Alfred's notes and to a notification.

Alfred opens every call with "Hello, you've reached <owner>'s phone; this
is Alfred, <owner>'s AI assistant." Callers are told they are talking to an
AI: it is the honest thing to do with clients, several jurisdictions
require it, and it stops a misunderstanding from becoming your problem.

Phone audio is 16 kHz wideband at best (mSBC), so the voice is phone
quality regardless of model; Kokoro's naturalness is well above that
ceiling.

## To start

1. **Pair the phone** (needs the phone in hand):
   ```sh
   bluetoothctl
   # in the prompt:
   scan on            # wait for the phone's name, then:
   pair XX:XX:XX:XX:XX:XX
   trust XX:XX:XX:XX:XX:XX
   connect XX:XX:XX:XX:XX:XX
   ```
   On the phone, allow **calls** (and optionally contacts) for the laptop.
   Check it worked:
   ```sh
   busctl --user call org.pipewire.Telephony /org/pipewire/Telephony \
     org.freedesktop.DBus.ObjectManager GetManagedObjects
   ```
   A phone shows up as `/org/pipewire/Telephony/ag1`.
2. **Allow the Python packages** (Pipecat, Kokoro, faster-whisper) to be
   installed into a virtualenv.
3. **Pick the brain for calls**: a local model (private, slower, weaker
   on this 8 GB laptop) or a free tier of Gemini or Groq (much better
   conversations, but call transcripts leave the machine).
