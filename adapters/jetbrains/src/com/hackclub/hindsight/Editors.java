package com.hackclub.hindsight;

import com.intellij.openapi.editor.event.EditorFactoryEvent;
import com.intellij.openapi.editor.event.EditorFactoryListener;

/** Editors opening and closing. */
public final class Editors implements EditorFactoryListener {
  @Override
  public void editorCreated(EditorFactoryEvent event) {
    Hindsight.get().editorOpened(event.getEditor().getDocument());
  }

  @Override
  public void editorReleased(EditorFactoryEvent event) {
    Hindsight.get().editorClosed(event.getEditor().getDocument());
  }
}
