# Decisions, moment by moment

For each of the eight moments: the decision, what the person must be able to see and do, what to ask for as evidence, and what bears on it. The short citations ("Amershi 9", "WCAG 3.3.4", "art 50(1)") are spelt out, dated and quoted in [the sources](sources.md). Where a sentence has no citation it is this guide's reasoning, and a finding that rests on it is **judgement**.

Nothing here was tested with users. These are decisions a design has to take, with what published sources say about each, and not a recipe that produces a good assistant.

## 1. First use

**Decide** what the person is told before they rely on it: that this is an AI system, what it can do, what it cannot, and how often it is wrong at the things it does.

- The statement that it is an AI belongs at or before the first exchange, in plain words, apart from the welcome text, and reachable by assistive technology. Where the EU regulation applies, its requirement is that the information be given "in a clear and distinguishable manner at the latest at the time of the first interaction or exposure" and in line with the applicable accessibility requirements (art 50(1) and 50(5)); "apart from the welcome text" is this guide's reading of "distinguishable". Where the regulation does not apply, the whole sentence is this skill's own rule.
- Capability is stated as things the person can ask for, and limits as things they should not rely on it for (Amershi 1). "I can draft, I cannot send" is a statement of capability; "I'm here to help" is not.
- Quality is stated where it matters: which kinds of answer to check, and against what (Amershi 2; NIST AI 100-1, MAP 2.2 on documenting a system's knowledge limits).
- A name, a face and a first-person voice are design choices with a cost: NIST AI 600-1 lists inappropriate anthropomorphising and emotional entanglement among the risks of how people and these systems are arranged (section 2, risk 7). Decide them on purpose, and for the people in "Before starting", item 4.

**Evidence to ask for:** the first screen or first reply, as shipped; whether the disclosure survives a deep link that skips onboarding; whether a returning person can find it again.

## 2. Memory and personal data

**Decide** what is kept beyond the conversation, on whose say-so, and how the person sees and changes it. Three things are often run together and should be kept apart: the transcript, what the product derives from it (a summary, a list of preferences, a profile), and what is sent elsewhere.

- Keeping recent context within a task is expected and useful (Amershi 12; WCAG 3.3.7 states the same idea for forms). Keeping things across sessions is a different decision and is the one that needs the person's say.
- If keeping rests on consent, turning it off must be as easy as turning it on (UK GDPR, art 7(3)), and declining must leave an assistant that still does its job, only without the personal touch.
- The person can see what is held about them, in words they can read, from inside the product (art 15; Amershi 17 for a single place to control it).
- The person can correct an item (art 16), remove one, and remove everything (art 17). A request made in ordinary words in the conversation is still a request: the ICO's guidance on erasure says one may be made "verbally or in writing", so the assistant must recognise "forget that" and "delete what you know about me" and either act or route them, and never answer as if they were small talk.
- When something learned changes what the assistant will do, say so at the time (Amershi 13 and 16): "I'll use British spelling from now on" tells the person both that something was kept and how to object.
- Say what deletion means before the person relies on it: what goes at once, what stays in backups and for how long, and what has already gone to others. The ICO's guidance on backups is quoted in [the sources](sources.md#law-and-guidance-uk-data-protection).
- What is remembered about one person never surfaces for another: a shared device, a shared workspace, a colleague's account. Whether a model can be made to forget what it was trained on is a harder question, which the ICO's guidance on AI discusses; do not promise it without the engineering to back it.

**Evidence to ask for:** the list of what is stored, from the people who built the storage; a demonstration of view, correct, delete one and delete all; the same after signing out and in; what a second person on the same device sees.

## 3. Acting

**Decide** which actions the assistant may take at once, which wait for a yes, and which it may never take.

- Sort the actions listed in "Before starting" by whether they can be undone and by who else is affected. WCAG 3.3.4 names the three protections for a consequential step, which are making it reversible, checking it, or confirming it, and names the cases that need one: legal commitments, financial transactions, and changing or deleting the person's data.
- A confirmation shows what will happen in the terms of its effect, not of the request: the recipient, the amount, the item, the time. "Send this message to these 43 people?" can be judged; "Proceed?" cannot.
- When the assistant is unsure what was meant, it asks or does the smaller thing (Amershi 10). A guess is acceptable for a draft and not for a payment.
- A yes covers that action, that once. A standing permission ("always do this") is a separate, named setting that the person can see and withdraw in the same place as the others (Amershi 17), and time spent together never creates one.
- A confirmation that times out fails safe, by doing nothing, and says so. If it must expire, WCAG 2.2.1 has the terms for warning and extending.
- After acting, say what was done, in enough detail to check, with the way to undo it if there is one. This is the guide's judgement; no source read for it sets it.

**Evidence to ask for:** the table of actions with the protection each has; each confirmation as the person sees it; what happens on no, on silence, and on closing the window; the record of what was done.

## 4. Answering

**Decide** how the person tells what the assistant knows from what it has produced, and how they check.

- NIST AI 600-1 defines confabulation as confidently stated content that is wrong, and describes automation bias as "excessive deference to automated systems". The two together are the hazard: fluent text, and a reader inclined to accept it. The design's job is to make checking cheap at the moments it matters.
- Where an answer draws on a document, a search or the person's own data, show which, close to the statement it supports, and let the person open it. Where it draws on nothing but the model, do not dress it as if it had a source.
- State doubt in words about the thing itself ("I could not find a date for this", "two sources disagree") and not as a general disclaimer under every reply, which people stop reading. A number for confidence needs evidence that it means something; without calibration data it is decoration, and this guide has read no source that supports showing one.
- Let the person ask why (Amershi 11), and answer with what was actually used: the inputs, the remembered items, the rule applied. An explanation invented afterwards is a second confabulation.
- Keep fact, inference and suggestion apart where a decision hangs on them (NIST AI 600-1, section 2, risk 8).

**Evidence to ask for:** answers with and without sources side by side; a question whose answer is not in the material; a question where the material conflicts; what "why" returns.

## 5. Being wrong

**Decide** how a person corrects the assistant, and what a correction changes.

- Correction is cheap and at hand: edit the result, say what was wrong, or discard it (Amershi 8 and 9). It does not need a form or a new conversation.
- A correction to a remembered fact changes the memory, and the person can see that it did (Amershi 15 and 16). "Noted" with no visible change is not a correction.
- A correction is not consent to anything else. Thumbs-down on an answer is not permission to use the conversation for training; ask separately if that is wanted.
- There is a way to report a problem that goes to a person, and it says what will happen next (NIST AI 100-1, MEASURE 3.3).
- When the mistake has already had an effect (a message sent, a file changed), the assistant says what happened and what can be reversed, before anything else. An apology in a human voice is a choice, and the same caution about anthropomorphising applies as in moment 1.

**Evidence to ask for:** a wrong remembered fact, corrected, then tested in a new session; a harmful error, reported, and what the person hears back.

## 6. Handing over

**Decide** when a person takes over, how the user asks for one, and what the person who takes over is given.

- The way to reach a person is visible in the same place throughout (WCAG 3.2.6), and asking for it in words works. If there is no person, say so, and say what there is instead.
- Name the cases where the assistant hands over without being asked: outside its scope, repeated failure, distress, a decision with serious consequences for the person. NIST AI 100-1, MANAGE 4.1, lists "appeal and override" among what a deployed system needs, and MANAGE 2.4 the means to disengage it.
- The person who takes over receives the conversation and what the assistant did, so the user does not start again (WCAG 3.3.7 states the principle for forms), and the user is told what was passed on.
- While waiting, the user knows they are waiting, roughly for how long, and whether they are still talking to the AI. On return, they are told again which they are talking to.
- Whether a decision about a person may be made without meaningful human involvement at all is a legal question with its own rules in the UK (the skill `uk-legal` of the module `evidence`, on Articles 22A to 22D). Flag it; do not settle it in a design review.

**Evidence to ask for:** the hand-over as the user sees it and as the member of staff sees it; what happens out of hours; the list of triggers.

## 7. Changing

**Decide** what the person is told when the assistant itself changes: a new model, a new capability, a change to what is remembered or to the terms.

- Tell the person when what it can do has changed, at the point where they would notice the difference (Amershi 18), and change behaviour in steps they can follow (Amershi 14).
- A new capability that acts or keeps data arrives switched off, or arrives with its own first-use moment. Consent given for the old behaviour does not cover the new one.
- If an update will change or discard what is remembered, say so beforehand and offer the export first.
- Keep a record the person can read of what changed and when. A person who notices different behaviour and can find no explanation has no way to recalibrate.

**Evidence to ask for:** the last change of this kind, and what users were shown; whether settings survived it.

## 8. Leaving

**Decide** how a person stops using the assistant, takes what is theirs, and has the rest deleted.

- Leaving is as easy to find as joining, and does not require a conversation with the assistant about why.
- Before deletion the person can take a copy of what they put in and what was kept about them, in a form they can read.
- Deletion says what it covers and when it completes, including backups and anything held by others, in the terms the ICO's guidance asks for, and the person receives a confirmation they can keep. The right has conditions ([sources](sources.md#law-and-guidance-uk-data-protection)); where something is kept because the law requires it, say what and why.
- Pausing is offered as well as leaving: memory off, history kept; or history cleared, account kept. People choose the smaller step when it exists.
- No farewell that works on the person's feelings to make them stay. NIST AI 600-1 names emotional entanglement as a risk of these systems; a design that uses it at the exit has chosen that risk.
- Come back afterwards with the same identity: nothing is remembered, and the first-use moment happens again.

**Evidence to ask for:** the path from any screen to deletion, counted in steps; the export; the confirmation; a return visit after deletion.
