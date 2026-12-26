"""SandpiperDB inside your program: MongoDB's queries on a local directory, without a server.

    from sandpiperdb import Client

    with Client("app.data") as client:
        birds = client.shore.birds
        birds.insert_one({"name": "sandpiper", "legs": 2})
        print(birds.find_one({"name": "sandpiper"}))

The classes have the names, arguments and results of PyMongo's, and raise its errors.
"""
from pymongo import ASCENDING, DESCENDING, GEO2D, GEOSPHERE, HASHED, TEXT, DeleteMany, DeleteOne, IndexModel, InsertOne, ReplaceOne, ReturnDocument, UpdateMany, UpdateOne, WriteConcern

from ._library import log_to, version
from .client import ChangeStream, Client, Collection, Cursor, Database, Session

MongoClient = Client  # for programs that were written for PyMongo

__version__ = "0.1.0"
__all__ = [
    "ASCENDING", "DESCENDING", "GEO2D", "GEOSPHERE", "HASHED", "TEXT",
    "ChangeStream", "Client", "Collection", "Cursor", "Database", "DeleteMany", "DeleteOne", "IndexModel", "InsertOne", "MongoClient", "ReplaceOne", "ReturnDocument", "Session", "UpdateMany",
    "UpdateOne", "WriteConcern", "log_to", "version",
]
