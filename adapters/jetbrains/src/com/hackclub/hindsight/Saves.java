package com.hackclub.hindsight;

import com.intellij.openapi.editor.Document;
import com.intellij.openapi.fileEditor.FileDocumentManagerListener;
import com.intellij.openapi.vfs.VirtualFile;

/** Files being saved, or read again because something else changed them on disk. */
public final class Saves implements FileDocumentManagerListener {
  @Override
  public void beforeDocumentSaving(Document document) {
    Hindsight.get().saving(document);
  }

  @Override
  public void beforeFileContentReload(VirtualFile file, Document document) {
    Hindsight.get().reloading(document);
  }

  @Override
  public void fileContentReloaded(VirtualFile file, Document document) {
    Hindsight.get().reloaded(document);
  }
}
