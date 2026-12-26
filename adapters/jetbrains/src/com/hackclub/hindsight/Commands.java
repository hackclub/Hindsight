package com.hackclub.hindsight;

import com.intellij.openapi.command.CommandEvent;
import com.intellij.openapi.command.CommandListener;

/** The end of each thing you had the IDE do: a key, a paste, a completion, a reformat. */
public final class Commands implements CommandListener {
  @Override
  public void commandFinished(CommandEvent event) {
    Hindsight.get().sendChanges();
  }

  @Override
  public void undoTransparentActionFinished() {
    Hindsight.get().sendChanges();
  }
}
