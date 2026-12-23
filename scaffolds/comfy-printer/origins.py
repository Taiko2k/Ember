"""Printers that were made from a picture, and what is kept of that picture.

Each has a file of its own in the data folder, named by its tag, so that such a
printer still works after this program was started again.
"""

import json
import os
import re
import time

import png
import workflow

WEEK = 7 * 24 * 3600


class Origin:
    """What a printer that was made from a picture goes by."""

    def __init__(self, graph, stem, number, told=False):
        self.graph, self.stem, self.number = graph, stem, number
        self.told = told         # whether Underworld knows the prompt already
        places = workflow.prompt_places(graph)
        self.text = places[0][0][places[0][1]] if places else None
        place = workflow.model_place(graph)
        self.model = f"{place[0]}/{place[1][place[2]]}" if place else None

    @classmethod
    def of_picture(cls, path):
        graph = workflow.only_pictures(workflow.check(png.read_workflow(path)))
        return cls(graph, *workflow.next_name(path))


class Store:
    """The files, readable only by the user: there are prompts in them."""

    def __init__(self, data):
        self.folder = os.path.join(data, "printers")

    def _path(self, tag):
        # Tags are made here, but come back from outside.
        if not isinstance(tag, str) or not re.fullmatch(r"[0-9a-f]{32}", tag):
            raise ValueError("not one of our tags")
        return os.path.join(self.folder, tag + ".json")

    def save(self, tag, origin):
        path = self._path(tag)
        os.makedirs(self.folder, mode=0o700, exist_ok=True)
        fd = os.open(path + ".new", os.O_WRONLY | os.O_CREAT | os.O_TRUNC | os.O_CLOEXEC, 0o600)
        with os.fdopen(fd, "w", encoding="utf-8") as file:
            json.dump({"graph": origin.graph, "stem": origin.stem, "number": origin.number,
                       "told": origin.told}, file)
        os.replace(path + ".new", path)

    def load(self, tag):
        """The origin, or None if there is none that can be used."""
        try:
            with open(self._path(tag), encoding="utf-8") as file:
                kept = json.load(file)
            return Origin(workflow.check(kept["graph"]), workflow.file_stem(kept["stem"]),
                          int(kept["number"]), bool(kept["told"]))
        except (OSError, ValueError, KeyError, TypeError, RecursionError, workflow.WorkflowError):
            return None

    def remove(self, tag):
        try:
            os.unlink(self._path(tag))
        except (OSError, ValueError):
            pass

    def tidy(self, live):
        """Removes what no printer has used for a week. `live`: the tags in use."""
        for tag in live:
            try:
                os.utime(self._path(tag))
            except (OSError, ValueError):
                pass
        try:
            with os.scandir(self.folder) as entries:
                for entry in entries:
                    if entry.is_file(follow_symlinks=False) \
                            and time.time() - entry.stat(follow_symlinks=False).st_mtime > WEEK:
                        os.unlink(entry.path)
        except OSError:
            pass
