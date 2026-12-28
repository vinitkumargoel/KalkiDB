"""Short ways to write many cases, for the modules in this directory."""


def no(cmd, **more):
    """A step that MongoDB refuses."""
    return {"run": cmd, "fails": True, **more}


def taken(cmd):
    """A step in a table of refused ones that MongoDB, against expectation, does."""
    return {"run": cmd, "fails": False}


def maker(area, **always):
    """The list of cases of a module, and two functions that add to it."""
    cases = []

    def case(feature, name, *steps, **more):
        how = {"call": steps[0]} if callable(steps[0]) else {"steps": list(steps)}
        c = {"area": area, "feature": feature, "name": name, **always, **how, **more}
        if "lane" in c and any("restart" in s for s in c.get("steps", ())):
            del c["lane"]
            c["alone"] = True   # only the main process can start a server again
        cases.append(c)

    def table(feature, rows, before=(), after=(), ok=True, **more):
        """One case per row: the steps before, the row's command or commands, the steps after. ok=False: MongoDB refuses them.
        before may be a function that gets the row's commands and gives the steps."""
        for name, cmd in rows.items():
            steps = cmd if isinstance(cmd, list) else [cmd]
            first = before(steps) if callable(before) else before
            case(feature, name, *first, *(steps if ok else [c if "run" in c else no(c) for c in steps]), *after, **more)

    return cases, case, table


def rows(n, f=lambda i: {}):
    """Documents with _id 0 to n-1, and what f adds to each."""
    return [{"_id": i, **f(i)} for i in range(n)]


EN2 = {"locale": "en", "strength": 2}


def adm(name, value=1, **more):
    """A command to the admin database."""
    return {name: value, **more, "$db": "admin"}


def agg(*pipeline, on="c", **more):
    return {"aggregate": on, "pipeline": list(pipeline), "cursor": {}, **more}


def modules():
    """For a module with several areas: the lists of cases, one for each, and a maker() whose list is added to them."""
    lists = []

    def area(name, **always):
        cases, case, table = maker(name, **always)
        lists.append(cases)
        return case, table

    return lists, area
