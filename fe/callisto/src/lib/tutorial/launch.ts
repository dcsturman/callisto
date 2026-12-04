import { createScenario, exit_scenario } from "lib/serverManager";
import { Lesson } from "lib/tutorial/lesson";
import {
  generateUniqueHyphenatedName,
  TUTORIAL_BUILDER_PREFIX,
  TUTORIAL_PREFIX,
} from "components/scenarios/ScenarioManager";
import { resetState, store } from "state/store";
import { AppMode, setAppMode, setLesson, setShowLessonList } from "state/tutorialSlice";
import { setJoinedScenario } from "state/userSlice";

/** Start a lesson in a fresh, private copy of its scenario. */
export function launchLesson(lesson: Lesson) {
  store.dispatch(resetState());
  // Out of any lesson still open, so nothing of it is judged as part of the
  // new one: switching lessons from the list goes straight from one to the
  // next.
  store.dispatch(setJoinedScenario(null));
  store.dispatch(setAppMode(lesson.builder ? AppMode.ScenarioBuilder : AppMode.Tutorial));
  store.dispatch(setLesson(lesson.id));
  const prefix = lesson.builder ? TUTORIAL_BUILDER_PREFIX : TUTORIAL_PREFIX;
  createScenario(prefix + generateUniqueHyphenatedName(), lesson.scenario);
}

/** Leave the lesson's scenario, back to the lesson list. */
export function leaveLesson() {
  store.dispatch(setShowLessonList(true));
  store.dispatch(setJoinedScenario(null));
  exit_scenario();
}
