KINDS = ((bool, "bool"), (int, "number"), (str, "text"), (list, "list"))


def classify(value):
    if value is None:
        return "none"
    for kind, name in KINDS:
        if isinstance(value, kind):
            return name
    return "other"
