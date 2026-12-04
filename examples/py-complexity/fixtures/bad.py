def classify(value):
    if value is None:
        return "none"
    if isinstance(value, bool):
        return "bool"
    if isinstance(value, int):
        if value < 0:
            return "negative"
        if value == 0:
            return "zero"
        return "positive"
    if isinstance(value, str):
        if not value:
            return "empty"
        if value.isdigit():
            return "digits"
        return "text"
    if isinstance(value, list):
        return "list"
    if isinstance(value, dict):
        return "dict"
    return "other"
